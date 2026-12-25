# CodeLeveler Server container deployment

[中文](DEPLOYMENT.zh-CN.md)

## 1. Scope and topology

CodeLeveler Server deploys as **independent single-instance containers**. The standard image runs only the existing `leveler` main binary with the `leveler server` subcommand. Every container owns its Runtime, `/workspace`, `LEVELER_HOME` (`/data`), configuration, credentials, SQLite state and HTTP API.

Horizontal scaling belongs to the external deployment system: it starts more independent containers, gives each its own HTTP address/port, API tokens, persistent volumes, Provider configuration and credentials, and handles routing, scheduling and health checks. CodeLeveler provides no cluster control plane, Worker Registry, Gateway, service discovery, cluster scheduler, autoscaling control plane, distributed locks, cross-node task migration, centralized user management/billing, Redis/Kafka/PostgreSQL, or Kubernetes Operator. An external business system can schedule work by calling the ordinary HTTP API; resident in-container schedule dispatch is off by default (see the [deployment capability matrix](DEPLOYMENT_CAPABILITY_MATRIX.md)).

## 2. Standard image

### 2.1 Build from committed source

The standard image must package the Linux `leveler` binary built with the release profile from **committed, clean** source. Image version and Git commit are traceable through OCI labels and the embedded build identity.

```sh
# On a Linux build host; the worktree must be clean (git status empty)
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
COMMIT=$(git rev-parse --verify HEAD)
cargo build --release --locked -p leveler-cli
cp target/release/leveler ./leveler

docker build \
  --build-arg LEVELER_VERSION="$VERSION" \
  --build-arg LEVELER_COMMIT="$COMMIT" \
  -t codeleveler-server:"$VERSION-${COMMIT:0:12}" .
```

- `.dockerignore` admits only `Dockerfile` and the staged `leveler` binary; source trees, build output, local runtime state and secrets never reach the Docker daemon.
- Dockerfile rejects a missing/`unknown` `LEVELER_VERSION` and requires `LEVELER_COMMIT` to be a 40-character lowercase hexadecimal Git commit, written to the `org.opencontainers.image.version` / `revision` labels.
- The image contains the `leveler` binary plus runtime dependencies (bash, git, bubblewrap, curl, tini, CA certificates); it contains no config, server tokens, Provider keys, host HOME, Docker socket, browser or language toolchain.
- Verify traceability:

```sh
docker image inspect codeleveler-server:"$VERSION-${COMMIT:0:12}" \
  --format '{{.Id}} {{index .Config.Labels "org.opencontainers.image.version"}} {{index .Config.Labels "org.opencontainers.image.revision"}}'
docker run --rm --entrypoint /usr/local/bin/leveler codeleveler-server:"$VERSION-${COMMIT:0:12}" --version
```

`leveler --version` must report the same version and full Git commit, without a dirty marker.

### 2.2 Process, user and signals

- Default entrypoint: `/usr/bin/tini -- /usr/local/bin/leveler server --repo /workspace --config-dir /data/configs --listen 0.0.0.0:8080 --token-file /data/secrets/server-tokens.json`. `tini` is PID 1 and reaps children and forwards signals.
- The image declares `STOPSIGNAL SIGTERM`. `docker stop` / Compose stop sends SIGTERM to PID 1, tini forwards it to `leveler server`, and the drain-first lifecycle starts: `/readyz` returns 503 with `draining`, new work is refused, in-flight tasks and pending approvals settle within the grace period, and the process exits 0. Default drain grace is 25 seconds; the Compose examples set `stop_grace_period: 45s`.
- Containers run as non-root `10001:10001`; Compose examples additionally set `cap_drop: [ALL]` and `no-new-privileges:true`. Never use `--privileged`, add `SYS_ADMIN`, or add capabilities to bypass sandbox setup.
- Persistent volumes: `/data` (`LEVELER_HOME`: config, tokens, session SQLite, runtime state, caches/sandbox scratch) and `/workspace` (Git working tree). The image declares `VOLUME ["/data", "/workspace"]`. Both directories must be owned and writable by `10001:10001`.

### 2.3 Health and readiness semantics

| Endpoint | Semantics | Consumer |
| --- | --- | --- |
| `GET /healthz` | Liveness: 200 `{"status":"ok"}` whenever the HTTP process answers; not a recovery/ready signal | Docker `HEALTHCHECK`, liveness probes |
| `GET /readyz` | Readiness: 200 `ready` only when listening, home ownership, startup recovery, model configuration and not draining all hold; otherwise 503 with `checks` details | Compose healthcheck, external routing |

Do not use `/healthz` to decide whether to route new work: it stays 200 while draining, while `/readyz` is 503.

### 2.4 Optional toolchain image variant

The standard image stays lean: it ships no language toolchains or browsers and never auto-downloads them. To compile and test code fully inside the container, explicitly build the derived variant:

```sh
docker build -f deploy/images/Dockerfile.toolchains \
  --build-arg BASE_IMAGE=codeleveler-server:local \
  -t codeleveler-server:toolchains deploy/images
```

The variant adds `build-essential` and `python3` on top of the standard image and inherits its non-root user, entrypoint, volumes, labels and security requirements; it adds no browser. Alternatively the deployment system can provide toolchains outside the image or through a read-only toolchain mount. Do not auto-download toolchains.

### 2.5 Docker runtime security options (required on Linux)

Restricted/Auto modes in a Linux container use unprivileged `bubblewrap` (bwrap) to create user, mount and PID namespaces, and a seccomp user-notification supervisor for protected-path creation. Docker defaults block this:

- Default seccomp only allows new namespace flags (`clone`/`unshare`, etc.) with `CAP_SYS_ADMIN`, so unprivileged bwrap fails with `No permissions to create new namespace`.
- Default AppArmor denies `mount`, so `Failed to make / slave` occurs.
- Docker's default `/proc` masks and read-only mounts make the kernel refuse a fresh proc mount inside a nested user namespace (`Operation not permitted`).

Use the repository's **minimal** profiles rather than privileged mode:

```sh
# Load once per host boot (requires AppArmor enabled on the host)
sudo apparmor_parser -r -W deploy/security/leveler-apparmor
```

Container options (already present in the Compose examples):

```
--security-opt no-new-privileges:true
--security-opt apparmor=leveler-container
--security-opt seccomp=<repo>/deploy/security/leveler-seccomp.json
--security-opt systempaths=unconfined
--cap-drop ALL
```

Notes:

- `deploy/security/leveler-seccomp.json` is derived from Docker's default profile and appends only the namespace/mount syscalls unprivileged bwrap needs plus `process_vm_readv` for the protected-path seccomp supervisor to read child memory; no capability is added.
- `deploy/security/leveler-apparmor` permits `mount` / `umount` / `pivot_root` and same-profile `ptrace` read checks while keeping the default `/proc` and `/sys` write denials. Because `systempaths=unconfined` removes Docker's default masked/read-only paths, the profile explicitly denies those paths (`/proc/kcore`, `/proc/keys`, `/proc/acpi`, `/sys/firmware`, etc.).
- The Compose examples require the **Compose v2 plugin**: it translates `systempaths=unconfined` into empty Docker mask lists and resolves a relative seccomp path against the Compose file directory. Compose v1 does not support these options.
- Do not substitute `--security-opt seccomp=unconfined` or `--privileged`: the former removes kernel syscall filtering and the latter removes the container boundary.
- This combination passed real sandbox acceptance on an Ubuntu 24.04 runtime image on a Linux x86_64 host with AppArmor enabled. Other kernels/distributions or hosts without AppArmor require their own equivalent verification before production use.
- If `bwrap` is unavailable to the server process (`PATH` lacks it or the launcher cannot start), non-Full Agent commands and confined scopes fail explicitly with a sandbox policy path/tool error; they are never downgraded to unconfined direct execution. Do not work around this by removing the sandbox or adding privileges.

## 3. Configuration, credentials and tokens

Typical `/data` layout:

```
/data/config.toml                     Provider/model config (api_key_env, never a plaintext key)
/data/secrets/server-tokens.json      HTTP API tokens (0600, 10001:10001)
/data/configs/                        Project config directory (--config-dir)
/data/run/                            Runtime locks, sockets, sandbox scratch
/data/state/                          Session databases, recovery and runtime state
/workspace/                           Git working tree
```

- **Server mode refuses plaintext credentials.** If Provider or `[web.search]` sets a non-blank plaintext `api_key` in `config.toml`, `leveler server` refuses to start and reports an error without echoing the key, requiring `api_key_env`. Local CLI/TUI config compatibility is unchanged; deployments inject real keys through container environment variables at start (the Compose examples use `DEEPSEEK_API_KEY`), never into the image or `/data/config.toml`.
- Token files follow the Server Mode contract: `read < write < admin`. Generate independent random tokens per instance; `approve_always` / `approve_project` and trust decisions need `admin`; give models/workspace files none of them.
- `/data/secrets/` must be a `0700` directory and token/config files `0600`, owned by `10001:10001`. The server never logs tokens or sends them to the model; the Agent-command sandbox hides `/data/secrets`, `/data/run/sockets`, hooks/permissions and project state.
- The HTTP API is plaintext HTTP; bind loopback/private networks or place it behind a TLS-terminating ingress gateway. There is no built-in TLS.
- Never mount host `~/.leveler`, host HOME, `/var/run/docker.sock` or unrelated directories into the container.

Single-instance preparation example:

```sh
mkdir -p run/single/data/secrets run/single/data/configs run/single/workspace
# Write run/single/data/config.toml (api_key_env) and
# run/single/data/secrets/server-tokens.json
sudo chown -R 10001:10001 run/single/data run/single/workspace
chmod 0700 run/single/data/secrets run/single/data/configs run/single/data
chmod 0600 run/single/data/secrets/server-tokens.json run/single/data/config.toml
git -C run/single/workspace init ...   # prepare a real project as uid 10001
```

## 4. Single-instance Docker Compose

```sh
export DEEPSEEK_API_KEY=...       # real Provider key, only in host/process environment
export LEVELER_IMAGE=codeleveler-server:1.0.30-<commit12>
export LEVELER_DATA_DIR="$PWD/run/single/data"
export LEVELER_WORKSPACE_DIR="$PWD/run/single/workspace"
docker compose -f deploy/compose/single-instance.yml up -d
```

The example binds HTTP to `127.0.0.1:18080` by default; override `LEVELER_BIND` / `LEVELER_PORT` as needed. Verify:

```sh
curl -fsS http://127.0.0.1:18080/readyz
docker compose -f deploy/compose/single-instance.yml ps
```

Stop with `docker compose ... stop` (or `docker stop -t 45`) for a graceful drain. Recovery after `docker kill -s KILL` on the same volumes follows section 7.

## 5. Multi-instance deployment

Start any number of independent containers from the same standard image (or its toolchain variant). Instances share no database, registry, lock, scheduler or network discovery; the external system selects an instance and routes HTTP requests. `deploy/compose/multi-instance.yml` defines A/B/C:

```sh
export LEVELER_IMAGE=codeleveler-server:1.0.30-<commit12>
export LEVELER_A_DATA_DIR=/srv/leveler/a/data
export LEVELER_A_WORKSPACE_DIR=/srv/leveler/a/workspace
export LEVELER_A_PROVIDER_KEY=...
# B and C likewise: separate data/workspace directories, ports, token files, Provider keys
docker compose -f deploy/compose/multi-instance.yml up -d
```

- **Scale out**: add D by copying a service block with its own name, port, two volumes, tokens and Provider key, and start only the new instance. Do not restart A/B/C or change their runtime state. **Scale in**: stop the target instance and wait for graceful drain; keep its persistent volumes; other instances never adopt or replay its tasks.
- **Independent recovery**: any instance can be stopped, removed and recreated on its original volumes; session history, workspace files and Git state survive, and other instances are unaffected. Container name/ID is not identity; persistent volumes and token config are.
- **Isolation negatives**:
  - A's API token accesses A only, never B/C/D; token files, ports and process boundaries are independent.
  - A's session ID or attachments cannot be read from B (cross-instance requests fail unauthorized/not found).
  - A second start on the same `LEVELER_HOME` (same `/data` volume) is refused by the home ownership lock and exits non-zero; it does not take over.
  - **Different `LEVELER_HOME` does not isolate a shared writable workspace.** Two instances mounting the same writable `/workspace` will concurrently modify the same files and Git metadata. That is a **deployment violation**, not a supported multi-instance configuration; CodeLeveler builds no cross-node distributed lock. The external deployment system must give each instance its own workspace or guarantee no concurrent writes on shared storage itself.
- Multi-instance qualification runs several containers on one Linux host (independent ports/volumes/processes); it makes no cross-node consistency claim. Cross-host scheduling, failover and routing remain external responsibilities.

## 6. Permissions, security and capability boundaries

- Server keeps the Permission V2 contract: new sessions default to `assisted` (EffectAuto, whose existing model has an Unrestricted write scope while still hiding control/credential paths and scrubbing child environments); sessions needing workspace write protection use `request_approval` (V2 LegacyAuto: workspace write fence plus protected-path fence); `full_access` and process-wide `--auto-approve` are off unless explicitly enabled by deployment flags. An approved exact action follows the existing contract and its prompt may state that approval lifts the workspace write fence for that execution.
- Container options do not replace that permission model: do not disable the sandbox, bypass approval, or default to FullAccess inside containers.
- The complete capability status (Runtime, Chat/Goal/Plan, Context Compaction, Memory, Tools, MCP, Skills, Sub-Agent, Permission, Provider/Model Switching, Execution Host/Background Task, Browser, Computer Use, Schedule, Session Recovery) and Linux-container test results are in the [deployment capability matrix](DEPLOYMENT_CAPABILITY_MATRIX.md). A capability not marked verified there must not be inferred from another platform.
- Schedules: `schedule.resident_dispatch=false` in the container and no resident dispatcher starts by default; Linux has no OS wakeup, and Agent scheduling conflicts with Server policy through unattended AutoApprove. External business systems scheduling ordinary tasks over HTTP are supported.

## 7. Persistence and recovery

- `/data` and `/workspace` are the only business persistent state; recreating a container on the same volumes restores session history, memory/schedule/project state and workspace files. Do not delete or share a volume between instances while running.
- Run the Docker daemon's data-root on persistent disk storage, not tmpfs: container/image metadata and daemon restart recovery depend on it, while bind-mounted `/data` and `/workspace` persist independently. The deployment operator must validate host reboot and storage-failure recovery for its own disk setup.
- Graceful SIGTERM shutdown drains first, settles tasks/approvals within grace, and exits 0.
- SIGKILL/crash recovery: the next start runs the existing `prepare_daemon` recovery; unfinished tasks without terminal facts project as `unknown`/non-running and **unknown external side effects are never auto-replayed**. Completed, persisted results are not re-executed on restart. Recovery acknowledgement and continuation follow the Server Mode API contract.
- Backup/upgrade: stop the instance and wait for exit before taking consistent backups of `/data` (including SQLite/WAL) and `/workspace`. Upgrade by stopping the old container (graceful drain) and starting the new image on the same volumes; roll back the same way with the old image. Tasks are never auto-migrated or replayed.

## 8. Troubleshooting

| Symptom | Check |
| --- | --- |
| Container exits at start mentioning `plaintext` / `api_key_env` | `config.toml` has a plaintext `api_key`; remove it and inject via environment variable |
| `readyz` stays 503, `recovery` not settled | Inspect `/readyz` checks and logs; wait for recovery or verify volume/lock ownership |
| Start fails with home lock / `already owns this LEVELER_HOME` | Another instance uses the same `/data` volume; every instance needs its own volume |
| Agent command fails with `bwrap: ... No permissions to create new namespace` / `Failed to make / slave` / `Can't mount proc` | Missing the repository seccomp + AppArmor + `systempaths=unconfined` combination or host AppArmor profile not loaded; check 2.5, never switch to privileged |
| Agent command fails with `the Linux sandbox launcher bwrap is unavailable` | Install bubblewrap in the runtime image or fix the server `PATH`; non-Full Agent/confined commands fail closed without an unconfined fallback |
| `docker compose` rejects `systempaths` / seccomp path | Use the Compose v2 plugin; the default seccomp path is relative to `deploy/compose` and points at `deploy/security/leveler-seccomp.json` |
| Command/file tools reject reads or writes | Check session permission mode and approvals; protected `.git`, `AGENTS.md`, `.leveler/skills` and control paths follow the contract; approving an action under `request_approval` may lift the write fence for that execution as the prompt states |
| `/v1/info` 401/403 | Check Bearer token and scopes; never use A's token on B |
| No compiler for build/test | The standard image ships no toolchain; use the explicit variant in 2.4 or provide one at deployment level |