# Reproducing the memory and semantic checks

Run these commands from the repository root on a POSIX machine with Python 3.11
or newer and the Rust toolchain specified in the repository. Install the normal
desktop development dependencies for Electron. On macOS the optional local
vector experiment uses Swift and NaturalLanguage. No vector model is required by
the product. Use a fresh output directory for each source or experimental arm.
Keep the results private. They contain synthetic conversations and tool traces.

```sh
P=scripts/msm_batch
OUT=docs/dev/msm-run
python3 -B "$P/run_validation.py" plan --out "$OUT"
python3 -B "$P/restore_assets.py" --help
cargo build --release --locked -p leveler-cli --bin leveler
python3 -B "$P/run_validation.py" run --offline --out "$OUT"
python3 -B "$P/run_validation.py" status --out "$OUT"
```

The offline defaults exclude model calls. The full offline matrix includes large
on-disk Vault fixtures and process termination tests. Use --suite or --case for
a smaller run. The crash feature is for isolated test processes only. The
packaged CLI must use its default features. Some historical integration tests
expect assets outside source control. Reconstruct them with restore_assets.py
before running the full crate. For the acceptance harness itself run

```sh
(cd scripts/msm_batch && python3 -B -m unittest discover -p 'test_*.py' && python3 -B -m unittest retrieval_test)
```

## Metered product paths

Only start these with permission to spend on the configured model. The local
OpenAI Chat recorder reads the selected profile and routes a single model. Pass
--config PATH for a different protected profile. The child process receives a
short-lived local key. Never supply a provider key on the command line. Calls
can use millions of tokens. Start with the probe. A rate-limit or authorization
failure stops new admissions to that job. Limit concurrent jobs as well as the
number of workers. Cancel with SIGINT and review the admission journal before
restarting an interrupted job.

```sh
python3 -B "$P/run_validation.py" run --live --case REAL-01 --out "$OUT"
python3 -B "$P/run_validation.py" run --live --suite semantic --suite relations --suite quality --workers 2 --out "$OUT"
python3 -B "$P/run_validation.py" run --live --suite provider --out "$OUT"
python3 -B "$P/run_validation.py" run --live --suite comparison --out "$OUT" \
  --base-binary /absolute/baseline/target/release/leveler --base-revision 0f3a68d0
python3 -B "$P/run_validation.py" run --suite usage --suite prefix --out "$OUT"
python3 -B "$P/run_validation.py" verify --out "$OUT"
python3 -B "$P/check_closure.py" --batch B --out "$OUT" --checkpoint "$OUT" --seal
```

Build both releases from clean, separate checkouts. Preserve the sibling
Cargo fingerprint directories and dependencies. Some baseline and final
workloads use an identical external Rust consumer of those exact libraries.
--product-source DIR with --binary PATH selects an independent clean build for
the provider or comparison suite. The binary must live inside that checkout. All linked Rust client
sources must match the clean checkout byte for byte. The driver revision and binary identity are logged separately.

Semantic cases submit normal natural-language turns. Relation and automatic
quality cases measure the extraction boundary separately. They supply the
synthetic user transcript through the session repositories and use a real
FlushMemory. Only the engine retrieves candidates, makes the real provider
request and applies observations. This prevents an earlier foreground tool
from completing the action before comparison. The labelled answers are held
outside the model input. The 330 non-model quality cases exercise real service
operations, including reopen, promotion, correction, isolation and forgetting.
Candidate scores are separate from persistence and final-recall scores.

## State and review

Each root owns one lock. Each attempt gets a new directory under
evidence/runner. execution-state.json points to the last result for each case.
execution-log.jsonl preserves state transitions. admissions.jsonl is written
before sending. provider-ledger.jsonl records returned or failed attempts.
product.json captures product rows. joined.json associates them with requests.
A cancellation estimate stays separate from measured tokens. Missing cache
counts, prices and unconfirmed delivery stay unknown. The runner never uses
an estimate as an actual charge.

Use resume with the same selection and output to skip intact successes. A
failed case requires retry --failed with an explicit selection after diagnosis.
An interrupted external request stays UNKNOWN and is excluded from automatic
replay. Check admissions, settlement and product records before considering a
new attempt in a separate reviewed run. Preserve both records. Do not combine
two results for the same case across roots. For independent shards, supply
--checkpoint for every disjoint shard below --out, placing the planned shard
first. Only seal after all processes have settled. The checker also expects
engineering-gates.json keyed by the gate names it reports as unverified.
Each entry includes the candidate commit, status and a files mapping of
relative evidence paths to SHA-256 checksums. Manifests should be retained
with the validation record. Verify with the same arguments without --seal.
A green matrix alone cannot close the engineering or safety review.

## Assembling independent journals

Keep all shards under the same private report directory. Run plan in the
first shard with the clean candidate. Wait for all provider requests, secondary
clients and crash tests to finish. Keep a trial, replay or baseline in a
separate shard. Pass only disjoint primary case sets to assemble. For example

```sh
python3 -B "$P/assemble.py" --out "$OUT" --accounting \
  --checkpoint "$OUT/checkpoints/offline" --checkpoint "$OUT/checkpoints/live"
python3 -B "$P/check_closure.py" --out "$OUT"
python3 -B "$P/check_closure.py" --out "$OUT" --seal
python3 -B "$P/check_closure.py" --out "$OUT"
```

The accounting step is a single offline pass over all real attempt records,
including failed experiments under the report directory. It also creates
a candidate-only journal in checkpoints/usage-final. Exclude standalone
usage and prefix cases from the input shards when using this step. A prefix
analysis requires segmented request evidence and comparable requests within
a session. The reported cache ratio has its own verification flag. Missing
provider counters never become zeros. The overall ledger and the candidate
subset are overlapping views and must never be added.

For optional historical comparisons place each clean historical build under
target/msm-batch/historical-REV and run history.py --live --revision REV --out
DIR. Use a unique output directory and the same model as the paired trials.
A missing release library or incompatible test client is a coverage gap.
Keep the failed attempt and diagnose it before deciding how to proceed.

The quality report separates duplicate counts, loss of the original record
and a rewrite of its contents at the original path. The false merge rate
here measures unintended rewrites on duplicate inputs. The relation matrix
independently reports erroneous replacement decisions and their targets.
Correction fixtures assert that the unrelated fact survived in its original
node. A failed or absent fixture makes quality coverage incomplete.

A reviewed upstream 5xx during cohort evaluation can be handled once with
retry_cohort.py --live --case ID --out SHARD --product-source DIR --binary TEST.
It requires the identical clean source, frozen data and test binary. It sends
only unscored variants with a confirmed service error and reconciled request
identity. Previous variants, including model mistakes, remain in the score.
It rejects unknown delivery and cancellation. The checker verifies both sets
of evidence. New release runs share one interprocess lock each for provider
and comparison work so those shards queue before starting timed trials.

## Source impact and evidence scope

Use a new release for the live provider, accounting, paired trials, final matrix,
recovery and engineering checks after any product fix. If a scored independent
suite remains valid, the optional inheritance.json in the report root records
the target identity and a shards list. Each item needs the exact prior source
identity, relative path, execution-state.json sha256, ordered changed_files from
git diff --name-only, permitted suites and a written reason. Only a clean
ancestor is eligible. The checker retains the actual original identity on every
row. Review the impact manually before supplying this file. A source match
alone does not show equivalent behavior.

When a recall turn has already transmitted the answer-bearing context and then
asks for clarification, preserve the failed or incomplete turn as such. A
separate relationship observation in supplement/CASE may be scored only from
the matching request, original Markdown and clarification events. The checker
recomputes the prompt hash, original note hashes and visible IDs. Missing,
cancelled or incomplete captures do not become successes. A malformed model
reply on a settled request is an incorrect prediction, not a retry candidate.

An assembled or sealed root is read-only for run_validation.py. Inspect
execution-state.json or use check_closure.py for that root. Assembly also
covers shared benchmark, simulation and control files in each runner directory.
An invalidated metered result is never replayed by resume or retry. Review
the original attempts and use a fresh directory for any authorized new run.

## Optional sentence vectors

The offline sentence experiment replays the frozen Capture candidates. Turn
results come from the input benchmark. To measure, use macOS with swiftc,
sandbox-exec and locally available English and Simplified Chinese sentence
models. The measurement denies network access and fails when models are
unavailable. Use an empty destination. To check an existing archive, use
--verify in place of --out. Replay only requires Python and the frozen
benchmark with its original identity and log.

```sh
python3 -B scripts/msm_batch/retrieval_sentences.py --base "$BENCHMARK" --out "$ARCHIVE"
python3 -B scripts/msm_batch/retrieval_sentences.py --base "$BENCHMARK" --verify "$ARCHIVE"
```
