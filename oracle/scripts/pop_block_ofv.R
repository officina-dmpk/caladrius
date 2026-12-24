# The least OFV of two linear models with a block Omega and strongly correlated random effects (POP-EST-03),
# for fits started from an Omega far too large. The data are read from
# `oracle/expected/pop/block_far_start.json` (simulated: 16 subjects, 6 times, correlation 0.95, rounded to 4
# decimals) and the OFV is written back into it. The marginal likelihood is written from its definition (y_i
# normal with mean theta1 + theta2 t and variance Z L L' Z' + sigma^2 I) and minimised by `nlminb` from 24
# random starts, then by BFGS. Base R and jsonlite.
args <- commandArgs(FALSE)
root <- file.path(dirname(sub("^--file=", "", grep("^--file=", args, value = TRUE)[1])), "..", "..")
file <- file.path(root, "oracle/expected/pop/block_far_start.json")
x <- jsonlite::fromJSON(file)
least_ofv <- function(y, q) {
  Z <- outer(x$time, seq_len(q) - 1, `^`)
  low <- which(lower.tri(diag(q), diag = TRUE)); scale <- c(2, 0.3, 0.05)[row(diag(q))[low]]
  ofv <- function(p) {
    L <- matrix(0, q, q); L[low] <- p[-(1:3)] * scale
    V <- tcrossprod(Z %*% L) + p[3]^2 * diag(length(x$time))
    U <- tryCatch(chol(V), error = function(e) NULL)
    if (is.null(U)) return(1e10)
    r <- backsolve(U, t(y) - p[1] - p[2] * x$time, transpose = TRUE)
    length(y) * log(2 * pi) + 2 * nrow(y) * sum(log(diag(U))) + sum(r^2)
  }
  set.seed(1)
  best <- NULL
  for (k in 1:24) {
    fit <- nlminb(c(10, -0.8, 1, rnorm(length(low))), ofv, control = list(eval.max = 1e4, iter.max = 1e4, rel.tol = 1e-15, x.tol = 1e-12))
    if (is.null(best) || fit$objective < best$objective) best <- fit
  }
  p <- best$par
  for (k in 1:5) p <- optim(p, ofv, method = "BFGS", control = list(reltol = 1e-16, maxit = 5000, ndeps = rep(1e-5, length(p))))$par
  L <- matrix(0, q, q); L[low] <- p[-(1:3)] * scale
  cat(sprintf("%d effects: OFV %.10f, sigma %.6f\n", q, ofv(p), abs(p[3]))); print(tcrossprod(L), digits = 6)
  ofv(p)
}
x$two$ofv <- least_ofv(x$two$y, 2)
x$three$ofv <- least_ofv(x$three$y, 3)
jsonlite::write_json(x, file, auto_unbox = TRUE, digits = 12, pretty = TRUE)
