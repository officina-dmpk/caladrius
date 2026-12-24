# Standard errors at a maximum where a block Omega has lost rank (POP-COV-03, `omega_singular`).
# Omega = l l' (rank one) or 0, so the free parameters are theta1, theta2, sigma and the vector l. The
# marginal likelihood is written from its definition (y_i normal with mean theta1 + theta2 t and variance
# Z l l' Z' + sigma^2 I) and maximised by Newton's method; the derivatives are Richardson-extrapolated central
# differences. r = 2 R^-1, s = 4 S^-1, sandwich = R^-1 S R^-1 (POP-COV-01), carried to Omega by the delta
# method. Base R and jsonlite.
#   1. the data of `fit_q2_block_boundary`: printed, the values of the test
#      `a_rank_one_block_has_the_standard_errors_of_an_independent_program` (crates/caladrius-fit);
#   2. three random effects (intercept, slope, slope of t^2) with Omega of rank one, and
#   3. the same design without any random effect (Omega = 0): simulated here, written with their standard
#      errors to `oracle/expected/pop/rank_deficient_block.json`.
args <- commandArgs(FALSE)
root <- file.path(dirname(sub("^--file=", "", grep("^--file=", args, value = TRUE)[1])), "..", "..")
rich <- function(f) (4 * f(0.5) - f(1)) / 3
standard_errors <- function(times, ys, powers, start, step) {
  q <- length(powers); n <- 3 + q; effects <- seq_len(q)
  ofv_i <- function(p, i) {
    t <- times[[i]]; y <- ys[[i]]
    z <- if (q > 0) as.numeric(outer(t, powers, `^`) %*% p[3 + effects]) else 0 * t
    r <- y - p[1] - p[2] * t
    a <- p[3]^2
    # The variance is a I + z z': determinant and inverse in closed form.
    d <- a + sum(z^2)
    length(r) * log(2 * pi) + (length(r) - 1) * log(a) + log(d) + (sum(r^2) - sum(z * r)^2 / d) / a
  }
  ofv <- function(p) sum(vapply(seq_along(ys), function(i) ofv_i(p, i), 0))
  unit <- function(j) step[j] * as.numeric(seq_len(n) == j)
  grad <- function(f, p) vapply(seq_len(n), function(j) rich(function(k) (f(p + k * unit(j)) - f(p - k * unit(j))) / (2 * k * step[j])), 0)
  hess <- function(p) {
    H <- matrix(0, n, n)
    for (i in seq_len(n)) for (j in seq_len(i)) H[i, j] <- H[j, i] <- rich(function(k) {
      a <- k * unit(i); b <- k * unit(j)
      if (i == j) (ofv(p + a) - 2 * ofv(p) + ofv(p - a)) / (k * step[i])^2
      else (ofv(p + a + b) - ofv(p + a - b) - ofv(p - a + b) + ofv(p - a - b)) / (4 * k^2 * step[i] * step[j])
    })
    H
  }
  p <- optim(start, ofv, method = "BFGS", control = list(parscale = step, reltol = 1e-15, maxit = 2000))$par
  for (it in 1:20) p <- p - solve(hess(p), grad(ofv, p))
  stopifnot(max(abs(grad(ofv, p) * step)) < 1e-8)
  R <- hess(p)
  g <- vapply(seq_along(ys), function(i) grad(function(x) ofv_i(x, i), p), numeric(n))
  S <- g %*% t(g)
  J <- diag(n)[1:3, , drop = FALSE]; estimate <- p[1:3]; names <- c("theta1", "theta2", "sigma")
  for (i in effects) for (j in seq_len(i)) {
    row <- rep(0, n); row[3 + i] <- row[3 + i] + p[3 + j]; row[3 + j] <- row[3 + j] + p[3 + i]
    J <- rbind(J, row); estimate <- c(estimate, p[3 + i] * p[3 + j])
    names <- c(names, sprintf("omega[%d,%d]", powers[i], powers[j]))
  }
  se <- function(C) sqrt(diag(J %*% C %*% t(J)))
  out <- rbind(estimate = estimate, sandwich = se(solve(R) %*% S %*% solve(R)), r = se(2 * solve(R)), s = se(4 * solve(S)))
  colnames(out) <- names
  list(ofv = ofv(p), table = out)
}
show <- function(name, x) { cat(sprintf("%s: ofv %.12f\n", name, x$ofv)); print(x$table, digits = 12, width = 200) }

case <- jsonlite::fromJSON(file.path(root, "oracle/expected/pop/fit_exact/fit_q2_block_boundary.json"), simplifyVector = FALSE)
number <- function(field) lapply(case$subjects, function(s) as.numeric(unlist(s[[field]])))
show("fit_q2_block_boundary", standard_errors(number("time"), number("y"), 0:1, c(9.14, -0.81, 1.1, 2.27, -0.04), c(1e-2, 1e-3, 1e-2, 1e-2, 1e-3)))

# 16 subjects at 6 times. The part of the noise that looks like a random effect (1, t, t^2) is shrunk to 0.3 of
# itself, so that the maximum is where Omega has lost rank. Rounded to 4 decimals: the data are these numbers.
set.seed(20261224)
times <- c(0.5, 1, 2, 4, 6, 8)
Q <- qr.Q(qr(outer(times, 0:2, `^`)))
simulate <- function(l) lapply(1:16, function(i) {
  e <- rnorm(6)
  round(10 - 0.8 * times + rnorm(1) * as.numeric(outer(times, 0:2, `^`) %*% l) + e - 0.7 * as.numeric(Q %*% (t(Q) %*% e)), 4)
})
record <- function(name, ys, powers, start, step) {
  x <- standard_errors(rep(list(times), 16), ys, powers, start, step)
  show(name, x)
  list(y = ys, ofv = x$ofv, parameters = colnames(x$table), estimate = x$table["estimate", ],
       sandwich = x$table["sandwich", ], r = x$table["r", ], s = x$table["s", ])
}
one <- record("rank_one", simulate(c(2, -0.3, 0.05)), 0:2, c(10, -0.8, 1, 2, -0.3, 0.05), c(1e-2, 1e-3, 1e-2, 1e-2, 1e-3, 1e-4))
zero <- record("zero", simulate(c(0, 0, 0)), integer(0), c(10, -0.8, 1), c(1e-2, 1e-3, 1e-2))
jsonlite::write_json(list(source = "oracle/scripts/pop_rank_one_se.R", time = times, rank_one = one, zero = zero),
                     file.path(root, "oracle/expected/pop/rank_deficient_block.json"), auto_unbox = TRUE, digits = 12, pretty = TRUE)
