# Baselines

`schemagap check --old` runs the tests of the old release each time. A baseline saves the result, so that checking a pull request takes seconds plus the time of your migrations.

```
schemagap record      # on the old release: writes baseline.schemagap
schemagap check       # on the new code: reads it
```

A baseline holds the schema of the old release and one of each kind of statement that its tests sent, with a few sets of values.

## Which release?

Compare with the version that is running while your migrations run.

| You deploy | Compare with |
|---|---|
| Every change on `main` | The commit the pull request starts from |
| Version tags | The newest tag. `check --old` finds it |

## With GitHub Actions

For projects that deploy every change on `main`. The first job saves a baseline for each commit on `main`. The second uses it in pull requests, and falls back to running the old tests if it is missing.

```yaml
name: schemagap
on:
  push:
    branches: [main]
  pull_request:
permissions:
  contents: read
jobs:
  record:
    if: github.event_name == 'push'
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v7
        with: { persist-credentials: false }
      - uses: actions/setup-python@v7
        with: { python-version: "3.13" }
      - run: python -m venv .venv && .venv/bin/pip install -r requirements.txt
      - run: pip install schemagap==0.1.0 && schemagap record
      - uses: actions/cache/save@v6
        with:
          path: baseline.schemagap
          key: schemagap-${{ github.sha }}
  check:
    if: github.event_name == 'pull_request'
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v7
        with: { fetch-depth: 0, persist-credentials: false }
      - uses: actions/setup-python@v7
        with: { python-version: "3.13" }
      - run: python -m venv .venv && .venv/bin/pip install -r requirements.txt
      - uses: actions/cache/restore@v6
        with:
          path: baseline.schemagap
          key: schemagap-${{ github.event.pull_request.base.sha }}
      - uses: IND-Anshuman/schemagap@v0.1.0
        with:
          baseline: baseline.schemagap
          old: ${{ github.event.pull_request.base.sha }}
```

Record on `main`, not on a tag: GitHub does not let pull requests read a cache that was made on a tag.

## Private data

A baseline contains values from your tests. Add `*.schemagap` to `.gitignore`. If your tests use real data, or if other people can download the file, use `schemagap record --no-values`. Then schemagap still finds missing tables and columns, but not broken rules such as a new required column.

## Good to know

- Record and check use the same major version of Postgres. If the settings have changed since, record again.
- If the old tests failed while recording, a check without a break ends with "not enough evidence".
