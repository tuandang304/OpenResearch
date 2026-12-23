# Kaggle (`--backend kaggle`)

Use this backend only when the user explicitly requests Kaggle or it is the
configured default (or the playbook's compute routing lists it). Each run is a
private script kernel on one of the user's Kaggle accounts and spends that
account's free weekly GPU or TPU quota; it costs no money.

`orx` drives Kaggle through the official Kaggle CLI (`kaggle`) on this machine.
It needs Linux or macOS, the CLI installed (`uv tool install kaggle`), and at
least one saved account. The user can save several accounts; each keeps its
own credentials and weekly quota. Check readiness first:

```sh
orx compute test kaggle
orx compute show kaggle --json      # CLI path and version, accounts, and each account's quota
```

`accounts` in that output lists every saved account with `active` (used when a
launch names none) and `quota.gpu` / `quota.tpu` (`usedHours`,
`remainingHours`, `totalHours`; `refreshAt` is when the week resets). `quota`
is `null` when Kaggle did not say; `error` explains an account that failed.

```sh
orx exp run <expId> --backend kaggle                    # two T4s on the active account
orx exp run <expId> --backend kaggle --flavor p100
orx exp run <expId> --backend kaggle --flavor t4@auto   # the account with the most GPU hours left
orx exp run <expId> --backend kaggle --flavor tpu@alice --timeout 6h
orx exp run <expId> --backend kaggle --flavor tpu-torch   # PyTorch on the TPU through TorchTPU
```

## Run any Kaggle CLI command

`orx kaggle <args>` runs the Kaggle CLI with any arguments, signed in as a
saved account, so you never handle the user's credentials. Nothing is blocked:
download or create datasets and models, join competitions and submit, list,
push, check or pull kernels. Put `--account <name>` before the Kaggle
arguments to use an account other than the active one. The exit code is the
CLI's own.

```sh
orx kaggle datasets download -d zalando-research/fashionmnist -p data/ --unzip
orx kaggle competitions submit -c titanic -f submission.csv -m "baseline"
orx kaggle --account alice kernels list --mine
orx kaggle kernels output alice/my-notebook -p out/
```

A run you want in Experiments, with its result delivered to this chat, still
uses `orx exp run --backend kaggle`.

## Choose the accelerator and account

| Flavor | Accelerator | Memory | Typical fit |
|---|---|---|---|
| `cpu` | CPU only (4 vCPU, ~30 GB RAM) | none | data prep, API-driven evals; uses no quota |
| `t4` | 2× NVIDIA T4 | 15 GB each | the default; inference up to ~7B in 4-bit, small fine-tunes, DDP across both GPUs |
| `t4-torch` | 2× NVIDIA T4, pinned PyTorch | 15 GB each | `t4` with orx's pinned PyTorch build, the same release `tpu-torch` runs |
| `p100` | NVIDIA P100 | 16 GB | single-GPU fp32 code; no bf16 and no fast fp16 tensor cores |
| `tpu` | TPU v5e-8 | 16 GB per chip | JAX code, or PyTorch code that brings its own TPU stack, on Kaggle's TPU image as is |
| `tpu-torch` | TPU v5e-8, pinned PyTorch with TorchTPU | 16 GB per chip | PyTorch on 8 TPU chips (`torch.device("tpu")`); compare its runs with `t4-torch` |

- Size the run the way the Colab guide does (parameters × bytes per parameter,
  plus activations); a single T4 holds 15 GB, so a model that needs more must
  shard across both T4s or use another backend.
- GPU runs share one weekly GPU quota per account (usually 30 hours); TPU runs
  have their own. Estimate the run's hours before launching and compare them
  with `remainingHours`. Use `@auto` to pick the account with the most hours
  left, or `@<account>` to keep a series of runs on one account.
- A session ends after 12 hours (9 on TPUs) whatever `--timeout` says; orx
  refuses longer timeouts. Split longer work into resumable runs.

## PyTorch on the TPU, comparable with the T4s

`t4-torch` and `tpu-torch` install the same pinned PyTorch release before the
run (torch, torchvision and torchaudio; the TPU adds TorchTPU, which replaces
PyTorch/XLA), check that it sees its accelerators, and set `ORX_TORCH_DEVICE`
(`cuda` or `tpu`), `ORX_DEVICE_COUNT` and `ORX_DIST_BACKEND` (`nccl` or
`tpu_dist`). `orx compute show kaggle --json` lists the pinned versions under
`pinnedTorch`. Each run writes `orx-env.json` (Python, package versions,
devices, parity variables) to its `kaggle-output` folder; diff two runs' files
before comparing their numbers. The kernel fails with the reason when the
stack cannot be installed or does not see the accelerator.

Before writing or porting training code for either flavor, read
`references/kaggle-torch.md` (or `orx skill compute/kaggle-torch`): it is the
parity recipe and the fixes for recompilation, precision, multi-chip launch,
data loading and checkpoints on TorchTPU. Use `tpu` instead only for JAX, or
code that pins its own TPU stack: `tpu-torch` removes `torch_xla` and upgrades
`libtpu`, which can break the image's JAX.

## Behavior

- Timeout defaults to 4 hours and bounds the command inside the kernel.
- The committed snapshot is uploaded as a private dataset, mounted in the
  kernel, and extracted into `/tmp/orx-run/repo`; the dataset is deleted when
  the run ends. Keep datasets and checkpoints out of Git and download them
  inside the run (the kernel has internet access).
- Synced secrets such as `HF_TOKEN` are **not** sent: the kernel's code is
  stored on Kaggle, so orx never writes secrets into it. A run that needs a
  secret belongs on another backend.
- Files the run writes to `$ORX_OUTPUT_DIR` (`/kaggle/working`) are downloaded
  into the run's `kaggle-output` folder when it ends, with the full kernel log.
- An account runs one TPU session at a time; a second TPU run on the same
  account waits or is refused until the first ends.
- GPUs and internet access need a phone-verified Kaggle account; Kaggle
  refuses the kernel otherwise, and the run fails with that reason.
- The kernel may wait in Kaggle's queue before it starts; the log says so. A
  kernel still queued after 10 minutes (often no free T4) is cancelled and
  pushed again under a new kernel name, up to 6 tries; after that the run fails
  with that reason. Try another flavor or run later.
- A controller on this machine follows the kernel and records its status and
  logs; do not kill it.
  Cancelling the run stops following the kernel, but Kaggle keeps it running
  until it ends or reaches its timeout; the log links the kernel page where the
  user can stop it sooner.
