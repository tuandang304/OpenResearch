# Sizing compute

```sh
orx compute prices --json              # credit left and GPU prices on every connected provider
orx compute                            # browse GPU offers across all providers
orx compute --gpu H100_SXM --count 1   # filter GPU offers
orx compute --cpu                      # browse CPU-only offers
```

- Decide GPU versus CPU first. API-driven evaluation and data preparation often
  run more cheaply on CPU.
- Estimate peak memory before choosing: accelerator memory for GPU runs, host
  RAM for CPU runs. The Colab guide has the rules of thumb for model weights,
  optimizer state, and activations.
- Pick the smallest shape that fits the model and a minimal batch.
- Before a run on this machine, read its free RAM with `orx compute show local
  --json` and follow the checks in the local guide.
- Escalate after a real OOM or hopelessly slow run instead of starting with the
  largest accelerator.
- Raise the timeout only for genuinely long runs.
