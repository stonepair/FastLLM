# Contributing to FastLLM

## Pull requests and commits

Use [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/) for pull request titles and commits that land on GitHub's `main` branch. FastLLM uses squash merging. The pull request title and description become the default commit subject and body.

```text
<type>[(<scope>)][!]: <summary>
```

Write a short English summary that starts with a verb, such as `add`, `fix`, or `document`. Use a lowercase type and, when helpful, a lowercase scope that names the affected area, such as `gateway`, `billing`, `web`, or `deploy`.

| Type | Use |
| --- | --- |
| `feat` | New user-facing behavior |
| `fix` | Bug fix |
| `perf` | Performance improvement |
| `refactor` | Internal code restructuring |
| `docs` | Documentation |
| `test` | Tests and fixtures |
| `build` | Build tooling, dependencies, or packaging |
| `ci` | CI workflows and configuration |
| `chore` | Routine maintenance |
| `revert` | Reversal of a previous change |

```text
feat(gateway): add a provider routing option
fix(billing): release reservations after upstream timeouts
docs: document the SQLite quick start
ci: run the workspace checks on pull requests
```

In the pull request description, explain what changed, why it changed, and how you verified it. Include issue references when relevant. For a direct commit to `main`, put any explanation after a blank line below the subject.

For breaking changes, add `!` before the colon and put a `BREAKING CHANGE:` footer at the end of the description or commit body. Explain what users need to change when upgrading.
