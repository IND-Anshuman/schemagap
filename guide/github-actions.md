# GitHub Actions

This checks every pull request against the newest version tag. Change the setup steps to what your project needs to run its tests.

```yaml
name: schemagap
on: pull_request
permissions:
  contents: read
jobs:
  old-release:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v7
        with:
          fetch-depth: 0              # schemagap needs the old release too
          persist-credentials: false
      - uses: actions/setup-python@v7
        with:
          python-version: "3.13"
      - run: python -m venv .venv && .venv/bin/pip install -r requirements.txt
      - uses: IND-Anshuman/schemagap@v0.1.0
```

A break fails the job, marks the migration file in the pull request, and is explained in the job summary.

If running the old tests in every pull request takes too long, [save a baseline](baselines.md).

## Inputs

| Input | Meaning | Default |
|---|---|---|
| `old` | The old release, as a tag or commit | The newest version tag before this commit |
| `baseline` | A file made by `schemagap record`. If it is missing, the old tests run | None |
| `strict` | `true` also fails for `LIKELY` and `WARNING` | `false` |
| `working-directory` | The folder of the project | `.` |
| `version` | Version of schemagap | The version of the action |

The output `exit-code` is 0, 1, 2 or 3, as in the [README](../README.md#use).

## Safety

- **Never use `pull_request_target`.** schemagap runs the code of the pull request, and that trigger would give this code your secrets. The action refuses to run there.
- It needs no write permission and posts no comments. This also works for pull requests from forks.
- The action needs a Linux runner with Docker, such as `ubuntu-latest`.

## Without the action

Install schemagap from npm or PyPI and run `schemagap check --old --github`. The option `--github` writes the summary and marks the files.
