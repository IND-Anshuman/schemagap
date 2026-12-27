# How it works

Every language talks to Postgres in SQL. So schemagap checks the SQL and does not need to understand your code.

```
old release:  migrations, then its normal tests  -->  Postgres log  -->  one of each kind of statement
                                                                                       |
old schema A  ------------------------------------------------------------------>  try on A
     copy of A  -->  new migrations  -->  new schema B  -------------------------->  try on B
```

1. **Record.** schemagap starts Postgres in a container, on a random port that only your computer can reach. It runs the old migrations and the old tests. Postgres writes every statement and its values to its log. Your tests can reset the database as often as they like.
2. **Group.** Thousands of statements become a few hundred kinds. For each kind, up to five sets of values are kept: every pattern of empty values first, then the longest values.
3. **Migrate.** A second container gets the old schema. The new migrations run on a copy, just as they will in production. The new schema is never built from nothing.
4. **Try.** Each statement runs on both schemas inside a transaction that is always rolled back. It counts only if it works on the old schema and fails on the new one. The tables are empty, so foreign keys are switched off.
5. **Explain.** schemagap repeats the new migrations one at a time on another copy, to find the one that causes each break.

## Levels

| Level | Meaning | Fails the check |
|---|---|---|
| `BREAKS` | The statement fails with the values that the tests sent | Yes |
| `LIKELY` | It fails under an assumption that the report explains. An example is an `UPDATE` tried on a row that schemagap made up | With `--strict` |
| `WARNING` | It works, but a result column is missing or has another type | With `--strict` |

## What it changes on your computer

It does not change your working folder. The old release is checked out into a temporary folder. Containers and copies are removed at the end, also after an error or Ctrl+C. `schemagap clean` removes what a killed run left behind.
