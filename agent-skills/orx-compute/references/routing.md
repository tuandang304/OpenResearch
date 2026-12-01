# Routing runs across providers

When the playbook says compute routing is on, pick the backend for each run
yourself, but only among the backends it lists. Run `orx compute status --json`
for which of them are connected and ready, and `orx compute prices --json` for
each provider's remaining credit and per-hour GPU prices.

- Fit first: the run's peak GPU memory, GPU count, RAM, and expected duration
  (each backend's guide says how to size it). Then cost: the cheapest ready
  option that fits, by `usdPerHour` times the expected hours. Then
  availability: skip an offer with `available: false`, and a provider that
  just failed with a capacity error, and use the next one.
- Never start a run that its provider's credit cannot finish. An offer's
  `runwayHours` is how long the provider's remaining balance lasts at that
  rate: Colab compute units, or the Google Cloud credit the user entered. When
  the expected duration plus a 25% margin exceeds it, and the run does not
  checkpoint and resume, choose another provider or a cheaper flavor. Subtract
  runs already in flight on that provider (Colab's `balance.burningPerHour`).
  Other `usage` providers bill afterwards and do not run out mid-run; `own`
  providers (local, ssh, slurm, k8s, ray) cost nothing per hour but are
  limited by their hardware and quota.
- `estimated: true` marks a published or third-party price, not the account's
  own rate. Re-read with `--fresh` before a long or expensive launch.
- Smoke-test and debug on the cheapest option (`local`, Colab `cpu`/`t4`, a
  Google Cloud `t4`)
  before spending on large GPUs.
- Independent experiments may run at the same time on different providers to
  finish sooner. Never split one experiment's run across providers.
- Results compared head to head must come from the same hardware class, or the
  comparison must say which GPU each came from. Training speed and, at times,
  numerics differ between GPUs.
- Read the guide for each backend you route to before its first launch, and
  record the backend and flavor of every run in the experiment notes.
