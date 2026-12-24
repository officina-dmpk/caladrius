# Caladrius population-fit oracle (POP-ORA-04, D-06 of specs/differences.md): independent fits of the 200 sealed
# replicates of the design `accurate`, by several forms of the objective.
#
# Written from specs/population.md only (POP-INN-01, POP-OBJ-02, POP-OBJ-04), without the engine's code. Forms:
#   linearised           POP-OBJ-02, the engine's FOCEI. This is the reference the sealed test reads.
#   laplace_expected     POP-OBJ-04 (b), what the FOCEI of nlmixr2est 5.0.2 computes (second_look/nlmixr2.json)
#   laplace_no_variance  POP-OBJ-04 (c)
#   laplace_full         POP-OBJ-04 (a), exact second derivatives
#   quadrature           the marginal likelihood by adaptive Gauss-Hermite, 9 nodes per random effect
# The last four are informational: they say where the bias of FOCEI on cl comes from.
#
# Method: base R, double precision. The conditional modes by a damped Gauss-Newton then three Newton steps; the
# outer problem on (log theta, log Omega, a^2, b^2) by L-BFGS-B with central differences, started at the truth.
# a^2 = 0 is a bound. The largest projected gradient of each fit is stored.
#
# Run: Rscript oracle/scripts/pop_sealed_fit.R [workers]   (base R and jsonlite; about 20 minutes on 3 cores,
# nearly all of it for the quadrature). Writes oracle/expected/pop/sealed_fit/accurate.json. Deterministic.
suppressMessages(library(jsonlite))
src <- sub("^--file=", "", grep("^--file=", commandArgs(FALSE), value = TRUE)[1])
ROOT <- normalizePath(file.path(dirname(src), "..", ".."))
ARGS <- commandArgs(TRUE)
WORKERS <- if (length(ARGS) >= 1L) as.integer(ARGS[1]) else 4L
K <- if (length(ARGS) >= 2L) as.integer(ARGS[2]) else 200L       # a smaller K is for trials: nothing is written
FORMS <- c("linearised", "laplace_expected", "laplace_no_variance", "laplace_full", "quadrature")
DOSE <- 100

# One row per (parameter point, subject), one column per time. eta, th, om: N x 3 in the order cl, v, ka.
model <- function(lp, t, deriv = TRUE) {
  cl <- exp(lp[, 1]); v <- exp(lp[, 2]); ka <- exp(lp[, 3]); k <- cl / v; d <- ka - k; c0 <- DOSE * ka / v
  ek <- exp(-outer(k, t)); ea <- exp(-outer(ka, t)); u <- (ek - ea) / d; f <- c0 * u
  if (!deriv) return(f)
  tt <- matrix(t, length(k), length(t), byrow = TRUE)
  fk <- c0 * (u / d - tt * ek / d); fa <- f / ka + c0 * (tt * ea / d - u / d)
  list(f = f, G = list(fk * k, -f - fk * k, fa * ka))
}
# h_i of POP-OBJ-04 and its gradient in eta
inner <- function(eta, p) {
  m <- model(p$th + eta, p$t); f <- m$f; s <- p$A + p$B * f * f; r <- p$y - f
  dh <- -2 * r / s + 2 * p$B * f / s * (1 - r * r / s)
  list(h = rowSums(log(s) + r * r / s) + rowSums(eta^2 / p$om),
       g = vapply(1:3, function(a) rowSums(dh * m$G[[a]]), numeric(nrow(eta))) + 2 * eta / p$om, f = f, G = m$G, s = s, r = r)
}
# batched symmetric matrices: array N x q x q
weighted <- function(G, w) { a <- array(0, c(nrow(w), 3, 3)); for (i in 1:3) for (j in 1:i) a[, i, j] <- a[, j, i] <- rowSums(G[[i]] * G[[j]] * w); a }
add_diag <- function(a, d) { for (i in seq_len(dim(a)[2])) a[, i, i] <- a[, i, i] + d[, i]; a }
chol_b <- function(a) {
  q <- dim(a)[2]; L <- array(0, dim(a))
  for (j in seq_len(q)) for (i in j:q) {
    s <- a[, i, j]; if (j > 1) for (l in 1:(j - 1)) s <- s - L[, i, l] * L[, j, l]
    L[, i, j] <- if (i == j) sqrt(s) else s / L[, j, j]
  }
  L
}
fwd <- function(L, b) { for (i in seq_len(ncol(b))) { if (i > 1) for (l in 1:(i - 1)) b[, i] <- b[, i] - L[, i, l] * b[, l]; b[, i] <- b[, i] / L[, i, i] }; b }
bwd <- function(L, b) { q <- ncol(b); for (i in q:1) { if (i < q) for (l in (i + 1):q) b[, i] <- b[, i] - L[, l, i] * b[, l]; b[, i] <- b[, i] / L[, i, i] }; b }
logdet <- function(L) { s <- 0; for (i in seq_len(dim(L)[2])) s <- s + 2 * log(L[, i, i]); s }
half_hessian <- function(eta, p) {            # exact, by central differences of the analytic gradient
  a <- array(0, c(nrow(eta), 3, 3)); e <- 1e-5
  for (i in 1:3) { d <- matrix(0, nrow(eta), 3); d[, i] <- e; a[, , i] <- (inner(eta + d, p)$g - inner(eta - d, p)$g) / (4 * e) }
  (a + aperm(a, c(1, 3, 2))) / 2
}
info_weight <- function(z, p) 1 / z$s + 0.5 * (2 * p$B * z$f / z$s)^2
modes <- function(eta, p) {
  z <- inner(eta, p)
  for (it in 1:60) {
    L <- chol_b(add_diag(weighted(z$G, info_weight(z, p)), 1 / p$om)); step <- -bwd(L, fwd(L, z$g)) / 2
    if (max(-rowSums(step * z$g)) < 1e-7) break
    nu <- rep(1, nrow(eta))
    for (b in 1:12) { zn <- inner(eta + nu * step, p); bad <- zn$h > z$h + 1e-12 * abs(z$h) + 1e-13; if (!any(bad)) break; nu[bad] <- nu[bad] / 2 }
    nu[bad] <- 0; eta <- eta + nu * step; z <- inner(eta, p)
  }
  for (it in 1:3) { L <- chol_b(half_hessian(eta, p)); eta <- eta - bwd(L, fwd(L, z$g)) / 2; z <- inner(eta, p) }
  c(z, list(eta = eta))
}
# Gauss-Hermite nodes for exp(-x^2) (Golub-Welsch), as standard normal nodes
gh <- local({ n <- 9L; J <- matrix(0, n, n); for (i in 1:(n - 1)) J[i, i + 1] <- J[i + 1, i] <- sqrt(i / 2)
  e <- eigen(J, symmetric = TRUE); ix <- as.matrix(expand.grid(1:n, 1:n, 1:n)); lw <- log(e$vectors[1, ]^2)
  list(z = matrix(sqrt(2) * e$values[ix], ncol = 3), lw = rowSums(matrix(lw[ix], ncol = 3))) })
# OFV (full constant) of each parameter point; X: P x 8 = log(cl, v, ka), log(Omega), a^2 / 4e-4, b^2 / 1e-2
ofv <- function(X, form, t, y, eta0) {
  P <- nrow(X); m <- nrow(y); n <- ncol(y); at <- rep(seq_len(P), each = m)
  p <- list(th = X[at, 1:3, drop = FALSE], om = exp(X[at, 4:6, drop = FALSE]), A = X[at, 7] * 4e-4, B = X[at, 8] * 1e-2, t = t, y = y[rep(seq_len(m), P), ])
  z <- modes(eta0[rep(seq_len(m), P), ], p); N <- length(at)
  if (form == "linearised") {
    C <- array(0, c(N, n, n)); for (i in 1:n) for (j in 1:i) { s <- 0; for (a in 1:3) s <- s + z$G[[a]][, i] * p$om[, a] * z$G[[a]][, j]; C[, i, j] <- C[, j, i] <- s }
    L <- chol_b(add_diag(C, z$s)); rho <- z$r; for (a in 1:3) rho <- rho + z$G[[a]] * z$eta[, a]
    v <- logdet(L) + rowSums(fwd(L, rho)^2)
  } else {
    H <- switch(form, laplace_expected = add_diag(weighted(z$G, info_weight(z, p)), 1 / p$om),
                laplace_no_variance = add_diag(weighted(z$G, 1 / z$s), 1 / p$om), half_hessian(z$eta, p))
    L <- chol_b(H); v <- z$h + rowSums(log(p$om)) + logdet(L)
    if (form == "quadrature") {
      q <- matrix(0, N, nrow(gh$z))
      for (k in seq_len(nrow(gh$z))) {
        e <- z$eta + bwd(L, matrix(gh$z[k, ], N, 3, byrow = TRUE)); f <- model(p$th + e, t, FALSE); s <- p$A + p$B * f * f
        q[, k] <- (z$h - rowSums(log(s) + (p$y - f)^2 / s) - rowSums(e^2 / p$om) + sum(gh$z[k, ]^2)) / 2 + gh$lw[k]
      }
      mx <- do.call(pmax, as.data.frame(q)); v <- v - 2 * (mx + log(rowSums(exp(q - mx))))
    }
  }
  list(v = as.vector(rowsum(v + n * log(2 * pi), at)), eta = z$eta[seq_len(m), ])
}
X0 <- c(log(c(5, 50, 1.5)), log(c(0.09, 0.04, 0.16)), 1, 1)
LOW <- c(rep(-5, 3), rep(-14, 3), 0, 1e-3)
fit <- function(job) {
  d <- read.csv(file.path(ROOT, "oracle", "data", "pop", "sealed", "accurate", sprintf("rep_%03d.csv", job$k)))
  t <- d$time[d$subject == d$subject[1]]; y <- matrix(d$conc, ncol = length(t), byrow = TRUE); stopifnot(d$time == rep(t, nrow(y)), d$dose == DOSE)
  eta <- matrix(0, nrow(y), 3); last <- NULL
  both <- function(x) {
    if (!is.null(last) && identical(last$x, x)) return(last)
    h <- 1e-4; one <- x - h < LOW; X <- matrix(x, 17, 8, byrow = TRUE)     # one-sided, second order, next to a bound
    for (i in 1:8) { X[2 * i, i] <- x[i] + h; X[2 * i + 1, i] <- x[i] + if (one[i]) 2 * h else -h }
    o <- ofv(X, job$form, t, y, eta); eta <<- o$eta; v <- o$v; u <- v[2 * (1:8)]; w <- v[2 * (1:8) + 1]
    last <<- list(x = x, v = v[1], g = ifelse(one, -3 * v[1] + 4 * u - w, u - w) / (2 * h)); last
  }
  r <- optim(X0, function(x) both(x)$v, function(x) both(x)$g, method = "L-BFGS-B", lower = LOW, control = list(maxit = 500, factr = 10, pgtol = 1e-5, lmm = 20))
  g <- both(r$par)$g; x <- r$par
  list(replicate = job$k, form = job$form, ofv = r$value, cl = exp(x[1]), v = exp(x[2]), ka = exp(x[3]), omega_cl = exp(x[4]), omega_v = exp(x[5]),
       omega_ka = exp(x[6]), a = sqrt(x[7] * 4e-4), b = sqrt(x[8] * 1e-2), gradient = max(abs(g[x > LOW | g < 0])))
}
jobs <- do.call(c, lapply(FORMS, function(f) lapply(seq_len(K), function(k) list(k = k, form = f))))
t0 <- proc.time()[3]
res <- parallel::mclapply(jobs, fit, mc.cores = WORKERS, mc.preschedule = FALSE)
bad <- vapply(res, inherits, TRUE, "try-error"); if (any(bad)) stop(res[[which(bad)[1]]])
tab <- do.call(rbind, lapply(res, as.data.frame)); truth <- c(cl = 5, v = 50, ka = 1.5)
summary <- lapply(FORMS, function(f) { s <- tab[tab$form == f, ]
  c(list(form = f, max_gradient = max(s$gradient)), lapply(setNames(nm = names(truth)), function(q) list(mean = mean(s[[q]]), bias = mean(s[[q]]) - truth[[q]], limit = 3 * sd(s[[q]]) / sqrt(K)))) })
for (s in summary) cat(sprintf("%-20s cl %.5f v %.4f ka %.5f, largest gradient %.1e\n", s$form, s$cl$mean, s$v$mean, s$ka$mean, s$max_gradient))
cat(sprintf("%.0f s\n", proc.time()[3] - t0))
if (K == 200L) {
  out <- list(schema = 1L, kind = "pop_sealed_fit", design = "accurate", generated_by = "oracle/scripts/pop_sealed_fit.R",
              versions = list(R = R.version.string, jsonlite = as.character(packageVersion("jsonlite"))), reference_form = "linearised",
              note = "only the rows of reference_form are read by a pass/fail test; the other forms are informational (D-06)",
              summary = summary, fits = lapply(res, function(r) r))
  dir.create(file.path(ROOT, "oracle", "expected", "pop", "sealed_fit"), showWarnings = FALSE, recursive = TRUE)
  con <- file(file.path(ROOT, "oracle", "expected", "pop", "sealed_fit", "accurate.json"), "wb")
  body <- sub('"fits":\\[', '"fits":[\n', toJSON(out, auto_unbox = TRUE, digits = NA)); writeLines(gsub("\\},\\{\"replicate\"", "},\n{\"replicate\"", body), con, sep = "\n", useBytes = TRUE); close(con)
}
