# Phase 4 offline intake

Use CPython 3.14.3 with Unicode 16.0.0 on macOS arm64, Linux x86-64 or Linux arm64. Prepare a virtual environment using the pinned binary wheels and hashes in `requirements.txt`; for offline installation, supply those wheels in a local wheelhouse:

```sh
python3.14 -m venv .venv
.venv/bin/pip install --no-index --find-links WHEELHOUSE --only-binary=:all: --require-hashes -r scripts/phase4-dataset/requirements.txt
.venv/bin/python -I scripts/phase4-dataset/intake.py --gsm8k-train TRAIN --gsm8k-test TEST --gsm1k-test ARROW PLAN.json
.venv/bin/python -I -m unittest discover -s scripts/phase4-dataset -p 'test_*.py'
```

`hydra dataset` runs the intake script embedded in its build. The standalone command above is useful for checking the selection. No source is fetched by intake. Verify and retain the original source files separately. The output is atomically replaced after successful intake. The source identity is the SHA-256, split and zero-based row. The plan preserves original training and development answers and converts evaluation labels to canonical unsigned decimal. Reference rows are the first 12 ranked evaluation rows. The exclusions include all Phase 2 screened test questions and their normalized held-out matches. The audit covers exact normalized matches. The [Phase 4 pilot](../../docs/phase-4.md#stage-serve-and-reconstruct-the-evaluation) uses the pinned GSM1k release on enrolled workers under the project owner's control.

The worker process has a 60-second wall-clock limit. Linux imposes a 4 GiB hard address-space limit with RLIMIT_AS. On macOS, setting RLIMIT_AS returned EINVAL in a direct libc test, so the supervisor monitors a 1 GiB resident memory limit at 50 ms intervals. This sampling can overshoot between checks and is not an OS hard memory ceiling. Inputs must match the exact byte lengths and SHA-256 digests before parsers are invoked. The JSONL and Arrow validation limits and package pins are embedded in plan evidence. On macOS, a caller requiring a hard memory ceiling must use an OS-level containment mechanism. Wheel hashes in the evidence identify all supported platform packages, not the host that happened to run intake. Install the wheels using `--require-hashes` in an isolated environment; version checks alone do not verify an already modified installation.
