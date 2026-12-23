# Caladrius population-fit oracle, card T-152 item 6: the nlmixr2 reference (POP-ORA-02, POP-ORA-03).
#
# Question answered: which formula does the FOCEI of nlmixr2 compute (OP-02)? The objective is read AT the
# parameters of each case of oracle/expected/pop/ofv/, with no outer iteration, and compared with the oracle's
# five forms (linearised, fo, laplace_full, laplace_expected, laplace_no_variance).
#
# Route: est = "focei" with foceiControl(maxOuterIterations = 0, covMethod = "", interaction = TRUE), with the
# parameters FREE in `ini()`. Two traps, both seen with nlmixr2est 5.0.2:
#   * with every parameter wrapped in fix(), the same call returns the numbers of its FOCE route, with conditional
#     modes that are not converged (theoph_combined: 670.44 instead of 349.11, some etas exactly 0);
#   * the FOCE route (interaction = FALSE) at 0 outer iterations gives that same number, so FOCE is not recorded.
# Recorded per case: the objective plus N ln 2pi, -2 logLik (adjLik), the closest form of the oracle and the gap.
#
# Run: Rscript oracle/scripts/pop_nlmixr2.R [workers]   (needs nlmixr2est and a C compiler; about 1 minute for the
# 20 cases). Writes oracle/expected/pop/second_look/nlmixr2.json.
suppressMessages({ library(jsonlite); library(nlmixr2est) })
src <- sub("^--file=", "", grep("^--file=", commandArgs(FALSE), value = TRUE)[1])
source(file.path(dirname(src), "pop_second_lib.R"))
ROOT <- repo_root2()
OUT <- file.path(ROOT, "oracle", "expected", "pop", "second_look", "nlmixr2.json")
dir.create(dirname(OUT), recursive = TRUE, showWarnings = FALSE)

ALL_IDS <- c(sprintf("syn_%s_%s", rep(c("iv", "oral", "pk2"), each = 4), rep(c("additive", "proportional", "combined", "combined_sd"), 3)),
             sprintf("theoph_%s", c("additive", "proportional", "combined", "combined_sd")),
             sprintf("indometh_%s", c("additive", "proportional", "combined", "combined_sd")))

# the model text: closed-form linCmt(), parameters fixed at the case values, random effects at Omega
model_function <- function(cs) {
  pars <- PARAMS[[cs$model]]
  lines <- character(); add <- function(...) lines <<- c(lines, paste0(...))
  add("function() {")
  add("  ini({")
  for (p in pars) add("    l", p, " <- ", format(log(cs$theta[[p]]), digits = 17))
  q <- length(cs$re)
  if (omega_is_block(cs$omega)) {
    # nlmixr2 block syntax: eta.a + eta.b ~ c(var_a, cov_ab, var_b), lower triangle by rows
    vals <- c(); for (i in seq_len(q)) for (k in seq_len(i)) vals <- c(vals, format(cs$omega[i, k], digits = 17))
    add("    ", paste0("eta.", cs$re, collapse = " + "), " ~ c(", paste(vals, collapse = ", "), ")")
  } else {
    for (i in seq_len(q)) add("    eta.", cs$re[i], " ~ ", format(cs$omega[i, i], digits = 17))
  }
  if (cs$error_model %in% c("additive", "combined", "combined_sd")) add("    add.sd <- ", format(cs$xi$a, digits = 17))
  if (cs$error_model %in% c("proportional", "combined", "combined_sd")) add("    prop.sd <- ", format(cs$xi$b, digits = 17))
  add("  })")
  add("  model({")
  for (p in pars) add("    ", p, " <- exp(l", p, if (p %in% cs$re) paste0(" + eta.", p) else "", ")")
  add("    cp <- linCmt()")
  add("    cp ~ ", switch(cs$error_model, additive = "add(add.sd)", proportional = "prop(prop.sd)",
                         combined = "add(add.sd) + prop(prop.sd)", combined_sd = "add(add.sd) + prop(prop.sd) + combined1()"))
  add("  })")
  add("}")
  eval(parse(text = paste(lines, collapse = "\n")), envir = globalenv())
}

event_table <- function(cs) {
  d <- cs$data; ids <- unique(d$id)
  do.call(rbind, lapply(seq_along(ids), function(i) {
    s <- d[d$id == ids[i], ]
    rbind(data.frame(ID = i, TIME = 0, EVID = 1, AMT = s$dose[1], DV = NA_real_),
          data.frame(ID = i, TIME = s$time, EVID = 0, AMT = NA_real_, DV = s$y))
  }))
}

one <- function(id) {
  cs <- load_ofv_case(ROOT, id)
  j <- fromJSON(file.path(ROOT, "oracle", "expected", "pop", "ofv", paste0(id, ".json")), simplifyVector = FALSE)
  dat <- event_table(cs); n <- sum(dat$EVID == 0)
  dir <- tempfile("nlmixr2"); dir.create(dir); old <- setwd(dir); on.exit(setwd(old))
  fit <- suppressMessages(nlmixr2(model_function(cs), dat, est = "focei",
    control = foceiControl(maxOuterIterations = 0, covMethod = "", interaction = TRUE, sigdig = 6, adjLik = TRUE, print = 0)))
  full <- as.numeric(fit$objf) + n * log(2 * pi); forms <- unlist(j$expected$total_full); gap <- full - forms
  list(id = id, model = cs$model, error_model = cs$error_model, objf_plus_n_ln_2pi = full, minus2ll_adjlik = -2 * as.numeric(logLik(fit)),
       oracle_total_full = as.list(forms), gap = as.list(gap), closest = names(which.min(abs(gap))))
}
args <- commandArgs(TRUE); workers <- if (length(args)) as.integer(args[1]) else 1L
cases <- parallel::mclapply(ALL_IDS, one, mc.cores = workers, mc.preschedule = FALSE)
bad <- vapply(cases, inherits, TRUE, "try-error"); if (any(bad)) stop(ALL_IDS[which(bad)[1]], ": ", cases[[which(bad)[1]]])
for (x in cases) cat(sprintf("%-24s %.6f closest %s gap to laplace_expected %.1e to linearised %.1e\n", x$id, x$objf_plus_n_ln_2pi, x$closest, x$gap$laplace_expected, x$gap$linearised))
out <- list(schema = 1L, kind = "pop_reference_nlmixr2", informational = TRUE, generated_by = "oracle/scripts/pop_nlmixr2.R",
            versions = list(R = R.version.string, nlmixr2est = as.character(packageVersion("nlmixr2est")),
                            rxode2 = as.character(packageVersion("rxode2")), jsonlite = as.character(packageVersion("jsonlite"))),
            cases = cases)
con <- file(OUT, open = "wb"); writeLines(toJSON(out, auto_unbox = TRUE, pretty = TRUE, digits = NA, null = "null", na = "null"), con, sep = "\n", useBytes = TRUE); close(con)
cat("pop_nlmixr2: ", length(cases), " cases; sha256 ", digest::digest(file = OUT, algo = "sha256", serialize = FALSE), "\n", sep = "")
