# FOCE with interaction for three subjects whose infusions last 1, 2 and 4 (POP-API-01 item 11): the
# linearised objective of POP-OBJ-02 written here from its definition, at the starting values and at
# its minimum. Base R only. Prints the values of the test
# `the_foce_i_fit_with_own_durations_is_that_of_an_independent_program` (crates/caladrius-fit).
times <- c(0.5, 1, 2, 3, 4, 6, 8)
durations <- c(1, 2, 4)
conc <- function(p, t, dur) {
  k <- p[1] / p[2]
  end <- pmin(t, dur)
  100 / dur / p[1] * (1 - exp(-k * end)) * exp(-k * (t - end))
}
truth <- list(c(10, 18), c(12, 23), c(9, 21))
y <- Map(function(p, d) conc(p, times, d) * rep(c(1.05, 0.95), 4)[1:7], truth, durations)

mode_of <- function(yi, dur, theta, om, a2) {
  g <- function(e) conc(theta * exp(e), times, dur)
  jac <- function(e) sapply(1:2, function(j) {
    h <- 1e-4 * (1:2 == j)
    (g(e - 2 * h) - 8 * g(e - h) + 8 * g(e + h) - g(e + 2 * h)) / 12e-4
  })
  phi <- function(e) sum((yi - g(e))^2) / a2 + sum(e^2 / om)
  e <- c(0, 0)
  for (it in 1:100) {
    J <- jac(e)
    step <- drop(solve(crossprod(J) / a2 + diag(1 / om), crossprod(J, yi - g(e)) / a2 - e / om))
    w <- 1
    while (w > 1e-8 && !isTRUE(phi(e + w * step) <= phi(e))) w <- w / 2
    if (w <= 1e-8 || max(abs(step)) < 1e-11) break
    e <- e + w * step
  }
  list(e = e, g = g(e), J = jac(e))
}
objective <- function(x) {
  theta <- exp(x[1:2]); om <- exp(x[3:4]); a2 <- exp(2 * x[5])
  sum(mapply(function(yi, dur) {
    m <- mode_of(yi, dur, theta, om, a2)
    V <- m$J %*% (om * t(m$J)) + a2 * diag(length(times))
    r <- yi - m$g + drop(m$J %*% m$e)
    as.numeric(determinant(2 * pi * V)$modulus) + sum(r * solve(V, r))
  }, y, durations))
}
x <- log(c(10, 20, 0.04, 0.04, 0.2))
cat("ofv at the start  ", format(objective(x), digits = 13), "\n")
for (i in 1:4) {
  fit <- optim(x, objective, method = if (i %% 2) "Nelder-Mead" else "BFGS",
               control = list(reltol = 1e-15, maxit = 4000, ndeps = rep(1e-5, 5)))
  x <- fit$par
}
cat("ofv at the minimum", format(fit$value, digits = 13), "\n")
cat("cl, v, var(cl), var(v), a:", format(exp(x), digits = 9), "\n")
