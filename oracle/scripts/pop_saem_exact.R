# Caladrius population-fit oracle: exact maximum likelihood of the 10 second-look cases, for SAEM (POP-SAEM-10).
#
# SAEM maximises the exact marginal likelihood, not a linearised one, so its reference is the maximum of
#   OFV = -2 * sum_i log Int p(y_i | eta) N(eta; 0, Omega) d eta          (the N*log(2*pi) term is included)
# computed here without any simulation: adaptive Gauss-Hermite quadrature (Pinheiro & Bates 1995), centred on
# each subject's mode and scaled by the Gauss-Newton curvature, NODES nodes per random effect. The optimum is
# found by BFGS on the logarithms from two starts. Standard errors are those of matrix R: sqrt(diag(2 H^-1)),
# H the Hessian of the OFV over (typical values, variances, error parameter) on the natural scale.
# A variance that goes to 0 is set to 0 (ZERO_SD) and the rest is maximised, and its SE computed, given that.
# `ofv_finer` is the OFV at the same estimate with NODES + 6 nodes: its distance to `ofv` is the quadrature error.
# Nothing here comes from Caladrius: base R, nlme (fdHess) and jsonlite; closed forms of pop_second_lib.R.
#
# Run: Rscript oracle/scripts/pop_saem_exact.R [case ...]   (about 2.5 minutes on 4 cores; writes
# oracle/expected/pop/saem_exact.json; with case names, prints them and writes nothing)
suppressMessages({ library(jsonlite); library(nlme); library(parallel) })
src <- sub("^--file=", "", grep("^--file=", commandArgs(FALSE), value = TRUE)[1])
source(file.path(dirname(src), "pop_second_lib.R"))
ROOT <- repo_root2()
OUT <- file.path(ROOT, "oracle", "expected", "pop", "saem_exact.json")
ZERO_SD <- 1e-10
FAR <- 1e6   # OFV given to the optimiser where the likelihood is not finite

# Gauss-Hermite nodes and weights for the standard normal weight (Golub & Welsch 1969)
hermite <- function(n) {
  J <- matrix(0, n, n); b <- sqrt(seq_len(n - 1))
  J[cbind(1:(n - 1), 2:n)] <- b; J[cbind(2:n, 1:(n - 1))] <- b
  e <- eigen(J, symmetric = TRUE)
  list(x = e$values, w = e$vectors[1, ]^2)
}
grid <- function(n, q) {
  g <- hermite(n)
  z <- as.matrix(expand.grid(rep(list(g$x), q)))
  w <- Reduce(`*`, as.list(expand.grid(rep(list(g$w), q))))
  list(z = z, lw = log(w) + rowSums(z^2) / 2 + q / 2 * log(2 * pi))
}

# The OFV of a case as a function of c(theta, sd of the random effects, sigma), natural scale.
make_ofv <- function(cs, nodes) {
  pars <- PARAMS[[cs$model]]; f <- get(PRED_FN[[cs$model]]); re <- cs$re
  np <- length(pars); q <- length(re); g <- grid(nodes, q); add <- cs$error_model == "additive"
  subjects <- split(cs$data, factor(cs$data$id, levels = unique(cs$data$id)))
  # predictions, one column per row of E (the random effects)
  predict_ <- function(s, th, E) {
    K <- nrow(E); n <- nrow(s)
    a <- lapply(pars, function(p) {
      j <- match(p, re)
      if (is.na(j)) rep(th[[p]], K * n) else rep(th[[p]] * exp(E[, j]), each = n)
    })
    names(a) <- pars
    matrix(do.call(f, c(list(time = rep(s$time, K), dose = rep(s$dose, K)), a)), n, K)
  }
  one <- function(s, th, om, sg) {
    n <- nrow(s)
    joint <- function(U) {   # -2 log of the joint density, at eta = U * om
      m <- predict_(s, th, sweep(U, 2, om, "*")); v <- if (add) sg^2 + 0 * m else (sg * m)^2
      colSums((s$y - m)^2 / v + log(2 * pi * v)) + rowSums(U^2) + q * log(2 * pi)
    }
    u <- rep(0, q); d <- 1e-5; cur <- joint(matrix(u, 1))
    for (it in 1:40) {       # the mode, Gauss-Newton with step halving
      B <- rbind(u, t(u + diag(d, q)), t(u - diag(d, q)))
      m <- predict_(s, th, sweep(B, 2, om, "*")); m0 <- m[, 1]; r <- s$y - m0
      G <- (m[, 1 + 1:q, drop = FALSE] - m[, 1 + q + 1:q, drop = FALSE]) / (2 * d)
      v <- if (add) rep(sg^2, n) else (sg * m0)^2
      gr <- -2 * crossprod(G, r / v) + 2 * u
      A <- crossprod(G / sqrt(v)) + diag(q)
      if (!add) { gr <- gr + crossprod(G, 2 / m0 - 2 * r^2 / (sg^2 * m0^3)); A <- A + 2 * crossprod(G / m0) }
      st <- -solve(A, gr / 2); k <- 1
      repeat {
        nu <- u + k * as.vector(st); nh <- joint(matrix(nu, 1))
        if ((is.finite(nh) && nh <= cur + 1e-12) || k < 1e-6) break
        k <- k / 2
      }
      if (k >= 1e-6) { u <- nu; cur <- nh }
      if (max(abs(st)) < 1e-9) break
    }
    L <- t(chol(solve(A)))
    l <- -0.5 * joint(sweep(g$z %*% t(L), 2, u, "+")) + g$lw + sum(log(diag(L)))
    mx <- max(l); -2 * (mx + log(sum(exp(l - mx))))
  }
  function(p) {
    th <- as.list(setNames(p[1:np], pars))
    v <- tryCatch(suppressWarnings(sum(vapply(subjects, one, 0, th = th, om = p[np + 1:q], sg = p[np + q + 1]))),
                  error = function(e) NaN)
    if (is.finite(v)) v else FAR
  }
}

run_case <- function(id) {
  cs <- load_ofv_case(ROOT, id); pars <- PARAMS[[cs$model]]; re <- cs$re
  np <- length(pars); q <- length(re); is_om <- np + 1:q
  nodes <- if (q == 3) 15L else 19L   # 7 nodes leave an error of 0.05 on the OFV of theoph_proportional
  ofv <- make_ofv(cs, nodes)
  minimise <- function(start, free) {
    full <- function(x) { p <- start; p[free] <- exp(x); p }
    r <- list(par = log(start[free]))
    for (h in c(1e-4, 1e-5)) r <- optim(r$par, function(x) ofv(full(x)), method = "BFGS",
      control = list(maxit = 300, reltol = 1e-14, ndeps = rep(h, length(free))))
    list(p = full(r$par), value = r$value)
  }
  x0 <- cs$xi[[if (cs$error_model == "additive") "a" else "b"]]
  all_ <- seq_len(np + q + 1)
  fits <- lapply(c(1, 3), function(w) minimise(c(unlist(cs$theta[pars]), sqrt(diag(cs$omega)) * w, x0), all_))
  values <- vapply(fits, `[[`, 0, "value"); best <- fits[[which.min(values)]]
  zero <- is_om[best$p[is_om]^2 < 1e-6]
  if (length(zero)) {
    at0 <- best$p; at0[zero] <- ZERO_SD; at0 <- minimise(at0, setdiff(all_, zero))
    if (at0$value <= best$value) best <- at0 else zero <- integer(0)
  }
  free <- setdiff(all_, zero)
  natural <- best$p; natural[is_om] <- natural[is_om]^2
  H <- fdHess(natural[free], function(x) {
    p <- natural; p[free] <- x; p[is_om] <- sqrt(p[is_om]); ofv(p)
  }, .relStep = 1e-3)$Hessian
  se <- rep(NA_real_, np + q + 1); se[free] <- sqrt(diag(2 * solve(H)))
  omega <- natural[is_om]; omega[is_om %in% zero] <- 0
  list(id = id, model = cs$model, error_model = cs$error_model, random_effects = I(re), nodes = nodes,
       ofv = best$value, ofv_finer = make_ofv(cs, nodes + 6L)(best$p), ofv_spread_of_starts = diff(range(values)),
       theta = as.list(setNames(natural[1:np], pars)), omega = I(omega), xi = natural[np + q + 1],
       se_theta = as.list(setNames(se[1:np], pars)), se_omega = I(se[is_om]), se_xi = se[np + q + 1])
}

wanted <- commandArgs(TRUE); ids <- if (length(wanted)) wanted else second_look_ids()
cases <- mclapply(ids, run_case, mc.cores = max(1L, min(4L, detectCores())), mc.preschedule = FALSE)
bad <- vapply(cases, inherits, TRUE, "try-error")
if (any(bad)) stop("failed: ", paste(ids[bad], collapse = ", "))
text <- toJSON(list(schema = 1, kind = "saem_exact", generated_by = paste0("oracle/scripts/pop_saem_exact.R (", R.version.string, ")"),
  method = "adaptive Gauss-Hermite quadrature of the marginal likelihood, BFGS; SE from the Hessian (matrix R)",
  cases = cases), auto_unbox = TRUE, digits = NA, pretty = TRUE, na = "null")
if (length(wanted)) cat(text, "\n") else writeLines(text, OUT)
