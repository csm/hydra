# Hydra agent instructions

## Start a run

1. If [AGENTS.local.md](AGENTS.local.md) exists, read it.
2. Read [DESIGN.md](DESIGN.md).
3. Read [docs/handoff.md](docs/handoff.md). Read [docs/handoff-history.md](docs/handoff-history.md) only when prior-round detail is needed.
4. Inspect the working tree before you edit files. Preserve changes from the user and other agents.
5. For substantial implementation work, delegate independent tasks to Terra subagents. Give each agent a file scope and acceptance criteria.

## Develop and review

- Keep protocol types independent of network and runtime libraries.
- Keep transport dependencies inside their probes during Phase 0.
- Use public inputs or synthetic data for network experiments.
- Make transport policies explicit. Enforce the selected policy after a reconnect.
- Review each subagent's diff against the acceptance criteria. Return specific gaps to the agent for correction.
- Run applicable checks through the normal entry points. Record the commands and observed outcomes.
- Never save evidence that must be kept in `target/` or any other build or temporary directory. Treat everything in those directories as disposable: `cargo clean` deletes `target/`, and Time Machine skips it. Save retained evidence in `~/hydra-evidence/<run-name>/`, outside the repository.
- If you need access to equipment or a decision that changes the project direction, ask the user.

## End a run

- Keep [docs/handoff.md](docs/handoff.md) to two parts only: a list of the next stages of development, and one section recording what the previous round accomplished.
- When a round finishes, move its entry from [docs/handoff.md](docs/handoff.md) to the top of [docs/handoff-history.md](docs/handoff-history.md), newest first, and replace it in the handoff with a single section for the new round. Do not accumulate older rounds, sign-off summaries, or other history in the handoff; link to the history file or the relevant phase document instead.
- In the previous-round section, record incomplete checks and their blockers. Identify the host and version for each network result.
- List each retained evidence directory in the handoff. State what it holds, whether it has a second copy, and which later stage needs it. Say when a directory is safe to delete.
- Keep credentials and raw access tokens out of logs and handoffs.
