# Standard errors at a rank-one maximum of a 2 x 2 block Omega (POP-COV-03, `omega_singular`), on the data
# of `fit_q2_block_boundary`: Omega = l l', so the free parameters are theta1, theta2, l1, l2 and sigma.
# The marginal likelihood is written from its definition (y_i normal with mean X theta and variance
# Z l l' Z' + sigma^2 I) and maximised by Newton's method; the derivatives are Richardson-extrapolated
# central differences. r = 2 R^-1, s = 4 S^-1, sandwich = R^-1 S R^-1 (POP-COV-01), carried to Omega by the
# delta method. Base R and jsonlite. Prints the values of the test
# `a_rank_one_block_has_the_standard_errors_of_an_independent_program` (crates/caladrius-fit).
args <- commandArgs(FALSE)
root <- file.path(dirname(sub("^--file=", "", grep("^--file=", args, value = TRUE)[1])), "..", "..")
case <- jsonlite::fromJSON(file.path(root, "oracle/expected/pop/fit_exact/fit_q2_block_boundary.json"), simplifyVector = FALSE)
subjects <- lapply(case$subjects, function(s) list(t = as.numeric(unlist(s$time)), y = as.numeric(unlist(s$y))))
ofv_i <- function(p, s) {
  z <- p[3] + p[4] * s$t
  r <- s$y - p[1] - p[2] * s$t
  a <- p[5]^2
  # The variance is a I + z z': determinant and inverse in closed form.
  q <- a + sum(z^2)
  length(r) * log(2 * pi) + (length(r) - 1) * log(a) + log(q) + (sum(r^2) - sum(z * r)^2 / q) / a
}
ofv <- function(p) sum(vapply(subjects, function(s) ofv_i(p, s), 0))
rich <- function(f, h) (4 * f(h / 2) - f(h)) / 3
unit <- function(j) as.numeric(seq_len(5) == j)
step <- c(1e-2, 1e-3, 1e-2, 1e-3, 1e-2)
grad <- function(f, p) vapply(1:5, function(j) rich(function(h) (f(p + h * unit(j)) - f(p - h * unit(j))) / (2 * h), step[j]), 0)
hess <- function(p) {
  H <- matrix(0, 5, 5)
  for (i in 1:5) for (j in 1:i) {
    H[i, j] <- H[j, i] <- rich(function(k) {
      a <- k * step[i] * unit(i); b <- k * step[j] * unit(j)
      if (i == j) (ofv(p + a) - 2 * ofv(p) + ofv(p - a)) / (k * step[i])^2
      else (ofv(p + a + b) - ofv(p + a - b) - ofv(p - a + b) + ofv(p - a - b)) / (4 * k^2 * step[i] * step[j])
    }, 1)
  }
  H
}
p <- c(9.14, -0.81, 2.27, -0.04, 1.1)
for (it in 1:20) p <- p - solve(hess(p), grad(ofv, p))
stopifnot(max(abs(grad(ofv, p))) < 1e-6)
R <- hess(p)
g <- vapply(subjects, function(s) grad(function(q) ofv_i(q, s), p), numeric(5))
S <- g %*% t(g)
J <- rbind(c(1, 0, 0, 0, 0), c(0, 1, 0, 0, 0), c(0, 0, 2 * p[3], 0, 0), c(0, 0, p[4], p[3], 0), c(0, 0, 0, 2 * p[4], 0), c(0, 0, 0, 0, 1))
se <- function(C) sqrt(diag(J %*% C %*% t(J)))
out <- rbind(estimate = c(p[1:2], p[3]^2, p[3] * p[4], p[4]^2, p[5]),
             sandwich = se(solve(R) %*% S %*% solve(R)), r = se(2 * solve(R)), s = se(4 * solve(S)))
colnames(out) <- c("theta1", "theta2", "omega11", "omega21", "omega22", "sigma")
cat(sprintf("ofv %.12f\n", ofv(p)))
print(out, digits = 12, width = 200)
