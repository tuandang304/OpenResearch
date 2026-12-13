# PyTorch on Kaggle T4s and TPUs, comparably (`t4-torch`, `tpu-torch`)

Use this with `--backend kaggle --flavor t4-torch` or `--flavor tpu-torch`.
Both kernels install the same pinned PyTorch release (`orx compute show kaggle
--json`, `pinnedTorch`): the CUDA 12.6 build on the T4s, the CPU build plus
TorchTPU on the TPU v5e-8. TorchTPU is Google's native PyTorch backend for
TPUs and replaces PyTorch/XLA: tensors live on `torch.device("tpu")`, eager
mode is the default, and `torch.compile` targets the TPU.

The same PyTorch release matters beyond the API: CPU random streams, weight
initialisation and data order are bit-identical across the two kernels only
when both run the same torch. Results still differ in the last bits (another
matmul unit, another reduction order), so compare runs statistically, never
bit for bit.

Each kernel exports:

| Variable | `t4-torch` | `tpu-torch` |
|---|---|---|
| `ORX_TORCH_DEVICE` | `cuda` | `tpu` |
| `ORX_DEVICE_COUNT` | `2` | the chips TorchTPU sees (8) |
| `ORX_DIST_BACKEND` | `nccl` | `tpu_dist` |
| `PYTHONHASHSEED` | `0` unless set | `0` unless set |
| `CUBLAS_WORKSPACE_CONFIG` | `:4096:8` unless set | — |

and writes `orx-env.json` (Python, package versions, devices, these
variables) into the run's `kaggle-output` folder. Before comparing two runs,
diff their files: `diff <(jq -S '.python, .packages' a/orx-env.json) <(jq -S
'.python, .packages' b/orx-env.json)`. Anything besides the accelerator build
that differs explains part of any gap.

## Write the code once for both

Keep the code portable (it should also run on CPU locally), and read the
device from the environment:

```python
import os, random
import numpy as np
import torch

DEVICE = os.environ.get("ORX_TORCH_DEVICE") or ("cuda" if torch.cuda.is_available() else "cpu")

def seed_everything(seed: int) -> None:
    random.seed(seed)
    np.random.seed(seed)
    torch.manual_seed(seed)  # CPU, and every accelerator backend that registered a seeder

torch.set_float32_matmul_precision("highest")  # TPU defaults to bf16 passes; see Precision
if DEVICE == "cuda":
    torch.backends.cudnn.benchmark = False
    torch.use_deterministic_algorithms(True, warn_only=True)

seed_everything(SEED)
model = build_model()          # build on CPU under the seed: identical weights on both
model = model.to(DEVICE)
```

Device random streams (dropout masks, `torch.randn(..., device=...)`) differ
between CUDA and TPU even with the same seed. Draw anything that must match on
the CPU and move it.

## Same examples in the same order

Fix the **global** batch size and let the per-device batch follow from the
world size: `per_device = GLOBAL_BATCH // world_size`, with `GLOBAL_BATCH` a
multiple of 8 so both kernels divide it. With

```python
sampler = torch.utils.data.distributed.DistributedSampler(
    dataset, num_replicas=world_size, rank=rank, shuffle=True, seed=SEED, drop_last=True)
loader = torch.utils.data.DataLoader(
    dataset, batch_size=per_device, sampler=sampler, drop_last=True,
    num_workers=4, worker_init_fn=lambda w: np.random.seed(SEED + w),
    generator=torch.Generator().manual_seed(SEED), persistent_workers=True)
for epoch in range(epochs):
    sampler.set_epoch(epoch)
```

step *t* of an epoch trains on the same `GLOBAL_BATCH` examples on 2 T4s and on
8 TPU chips: the sampler permutes indices with the seed, and the ranks' batches
of one step together form one contiguous slice of that permutation. Keep the
learning rate, warmup and gradient accumulation tied to the global batch.
Random augmentations that run in loader workers are seeded per worker, so keep
`num_workers` the same on both kernels.

BatchNorm normalises over the per-device batch, which is 4× smaller on the TPU
here; use `torch.nn.SyncBatchNorm.convert_sync_batchnorm(model)`, or a norm
that does not depend on the batch (LayerNorm, GroupNorm), when runs must
match.

## Launch on every device

One process per device, the same command on both kernels:

```sh
if [ "$ORX_TORCH_DEVICE" = tpu ]; then
  eval "$(python -m torch.tpu.distributed | sed 's/^/export /')"
fi
torchrun --nproc_per_node="$ORX_DEVICE_COUNT" train.py
```

`python -m torch.tpu.distributed` prints the TPU topology variables the
workers need (`TORCH_TPU_TOPOLOGY`, `TORCH_TPU_SLICEBUILDER_ADDRESSES`,
`WORLD_SIZE`). Export them only for a multi-process launch: a single-process
run with them set expects the other ranks. In `train.py`:

```python
import torch.distributed as dist
dist.init_process_group(backend=os.environ.get("ORX_DIST_BACKEND", "nccl"))
rank, world_size = dist.get_rank(), dist.get_world_size()
local_rank = int(os.environ["LOCAL_RANK"])
if DEVICE == "cuda":
    torch.cuda.set_device(local_rank)
    device = torch.device("cuda", local_rank)
else:
    device = torch.device(DEVICE)  # TorchTPU gives each worker its own chip
model = torch.nn.parallel.DistributedDataParallel(model.to(device))
```

TorchTPU supports DDP, FSDP2, DTensor and the usual collectives. Every rank
must issue the same collectives with the same shapes in the same order: a
collective inside `if rank == 0:` or a last batch of a different size
deadlocks or corrupts memory. Log and save on rank 0 only around code that
runs no collective.

## Recompilation and dynamic shapes

The TPU compiles each new combination of shapes and ops; a shape seen for the
first time costs seconds to minutes. Keep shapes static:

- `drop_last=True` for training; pad the last evaluation batch to the full
  size and mask the padding out of the metric.
- Pad sequences to a few fixed lengths (buckets) instead of the batch's
  longest; for generation use a static KV cache (`cache_implementation="static"`
  in Transformers) and a fixed `max_new_tokens`.
- Don't read tensors back every step: `loss.item()`, `print(tensor)`,
  `tensor.cpu()` and Python `if` on tensor values force a sync and, under
  `torch.compile`, a graph break. Accumulate metrics on the device and read
  them every N steps.
- Compile the step with `torch.compile(step, backend="tpu", fullgraph=True)`
  once it runs eagerly; `fullgraph=True` turns a graph break into an error
  naming its line, and TorchTPU defaults to `dynamic=False`. Run with
  `TORCH_LOGS=recompiles,graph_breaks` to list each recompilation and why.
- Exclude the first steps (compilation) from timing and throughput numbers.

## Precision

The largest systematic difference between the kernels. CUDA computes float32
matmuls in float32 (the T4 has no TF32); the TPU's default float32 matmul is a
single bfloat16 pass with float32 accumulation. `set_float32_matmul_precision
("highest")` in both makes float32 mean the same thing; `"high"` is TorchTPU's
float32-parity setting and is faster. Keep `torch.tpu.allow_excess_precision`
at its default `False` so fused TPU programs round like eager code.

Mixed precision cannot be the same on both: the T4 has fast fp16 but no bf16
tensor cores, the TPU computes in bf16 and has no fp16 path. For a comparison
run, train both in float32 first. When you then switch the TPU to bf16
(`torch.autocast("tpu", dtype=torch.bfloat16)`, no GradScaler) and the T4 to
fp16 (`torch.autocast("cuda", dtype=torch.float16)` with
`torch.amp.GradScaler`), report the change as part of the result, not as
noise. To judge a bf16 gap, compare it with the same model's bf16 error on CPU:
a TPU error more than about twice that floor points at a TPU issue.

## Checkpoints

Save portable checkpoints that either kernel can resume:

```python
def to_cpu(obj):
    return torch.utils._pytree.tree_map(lambda t: t.detach().cpu() if torch.is_tensor(t) else t, obj)

if rank == 0:
    state = {"model": to_cpu(model.module.state_dict()), "optim": to_cpu(optim.state_dict()),
             "step": step, "rng": torch.get_rng_state()}
    tmp = os.path.join(os.environ["ORX_OUTPUT_DIR"], "ckpt.pt.tmp")
    torch.save(state, tmp)
    os.replace(tmp, tmp[:-4])
dist.barrier()
# resume: torch.load(path, map_location="cpu"), load_state_dict, then .to(device)
```

Kaggle ends a TPU session after 9 hours and a GPU session after 12; checkpoint
at least hourly and make the script resume from the latest checkpoint it
downloads at start. For FSDP, use `torch.distributed.checkpoint`, which
TorchTPU supports.

## Kaggle TPU specifics

- TPU v5e-8: 8 chips with 16 GB HBM each on one host.
- An account runs one TPU session at a time, and TPU hours are a weekly quota
  separate from GPU hours.
- `tpu-torch` removes the image's `torch_xla` (built for another torch) and
  upgrades `libtpu` for TorchTPU; JAX on the image may stop working in that
  kernel. JAX code belongs on `tpu`.
- The kernel preloads tcmalloc when the image has it, as TorchTPU recommends.
- Install other packages in the run command without letting pip replace torch:
  `pip install -c <(pip freeze | grep -E '^torch') <packages>`.
