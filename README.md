# schemagap

**Will the last release still work after the new migrations run?**

During a deploy, the old version of your app often keeps running for a while on the new database schema, and after a rollback it does so for longer. If a migration takes away something the old version needs, users see errors, and normal tests miss it because they only try new code with the new schema.

schemagap runs the tests of your last release, records the SQL they send to Postgres, and tries every statement again on the new schema. You don't have to write any rules or extra tests.

## Example

This Django migration adds an *optional* column, which looks harmless:

```python
operations = [migrations.AddField("Order", "name", models.TextField(null=True))]
```

But the last release has a query that joins orders and users and asks for `name`:

```
$ schemagap check --old

Old release: v1.0.0 (874a4ea304)
Checked 11 of 11 different statements captured from its tests.

BREAKS  1 statement: column reference "name" is ambiguous (42702)
    migration: shop.0002_add_order_name
    SELECT name, total FROM shop_order o JOIN shop_user u ON u.id = o.user_id WHERE total > ?

fix (42702): A new column has the same name as a column in another table of this query. Choose another name, or first deploy code that writes table.column.

The old release would fail on the new schema: 1 statement.
```

It finds dropped and renamed columns, new required columns, changed types and new check rules in the same way.

## Install

You need Docker and Git. Choose one:

```
npm install --save-dev schemagap     # then: npx schemagap
pip install schemagap
cargo install --git https://github.com/IND-Anshuman/schemagap --locked
```

Or download a program for Linux, macOS or Windows from the [releases](https://github.com/IND-Anshuman/schemagap/releases). Checks are tested on Linux and Windows. On macOS only the parts that don't need Docker are.

## Use

Run these in the folder of your project:

```
schemagap doctor         # finds setup problems and says what to do about them
schemagap check --old    # compares your working folder with the newest version tag before it
```

`--old` checks out the old release into a temporary copy, installs its dependencies there and runs its tests. To choose the release yourself, use `--old v1.4.0` or a commit.

If that takes too long, save a [baseline](guide/baselines.md) when you release, and use it later:

```
schemagap record         # on the old release: writes baseline.schemagap
schemagap check          # on the new code: reads baseline.schemagap
```

**In pull requests**, the [GitHub Action](guide/github-actions.md) marks the migration that causes a break. It needs no write permission.

| Exit code | Meaning |
|---|---|
| 0 | No captured statement newly failed |
| 1 | The old release would fail |
| 2 | Not enough evidence, for example because the old tests failed |
| 3 | Setup problem |

The report has three levels. `BREAKS` is certain and gives exit code 1. `LIKELY` depends on something that schemagap cannot see, such as your database driver. `WARNING` means the query still runs but its result has changed. The last two only fail the check with `--strict`.

[Fixing a failure](guide/fixing-a-failure.md) shows how to split a change over two releases.

`--json FILE` also writes the report as JSON. If a run was killed, `schemagap clean` removes what it left behind.

## Supported projects

| Project | Settings needed |
|---|---|
| Django (tested with 5.2 and 6) | None in most cases |
| Rails 7.1 and later | None in most cases |
| Anything else that uses Postgres 15 or later | The two commands below |

For other projects, create `schemagap.toml`:

```toml
[commands]
setup = "npm ci"                      # only for --old: installs dependencies
migrate = "npx prisma migrate deploy"
test = "npx vitest run"

[env]
DATABASE_URL = "{url}"                # also: {host} {port} {user} {password} {database}
```

You can use the same file to change single settings of a supported project, for example the Postgres image if you need an extension:

```toml
postgres_image = "postgis/postgis:17-3.5"
```

### Accept a break

Some breaks are fine, for example in a table that nobody uses. Name the migration as the report shows it, and give a reason and an end date. The break stays in the report but no longer fails the check.

```toml
[[accept]]
migration = "shop.0002_drop_nick"
reason = "The nickname page is switched off"
expires = 2027-01-31
```

## What it cannot tell you

schemagap only knows the SQL that your old tests send. **A clean result does not prove that a deploy is safe.** Among other things it cannot see queries without a test, duplicates under a new unique rule, changes in meaning, and locks. The [list of limits](guide/limits.md) says what to do about each. [How it works](guide/how-it-works.md) explains the steps.

## Other tools

| Tool | Choose it if |
|---|---|
| [squawk](https://github.com/sbdchd/squawk), [strong_migrations](https://github.com/ankane/strong_migrations), [django-migration-linter](https://github.com/David-Wobrock/django-migration-linter) | You want fast rules about locks and risky changes, with no tests to run. They can't know which queries your last release sends, so they also warn about a dropped column that nobody uses. They go well together with schemagap |
| [Rollskew](https://github.com/Saffy69/rollskew), [pgrollout](https://github.com/mark-taeyoung/pgrollout) | You want to really run the old app on the new schema. That also finds errors in the app itself. You write tests for it that don't reset the database |
| [sqlc verify](https://docs.sqlc.dev/en/latest/howto/verify.html) | All your queries are in sqlc, and you can use its cloud service |
| [pgroll](https://github.com/xataio/pgroll) | You want to avoid the problem: it offers the old and the new schema at the same time |
| [Speedscale](https://speedscale.com) | You want to replay recorded production traffic, with a commercial product |

## Security and private data

- schemagap runs your project's own commands. In GitHub Actions, use the `pull_request` trigger with read-only permissions, never `pull_request_target`.
- Captured statements only run inside its own containers, which listen on 127.0.0.1. There is no option to point it at another database.
- A baseline holds values from your test data. Keep `*.schemagap` out of Git, or use `record --no-values`. That still finds missing tables and columns, but not broken rules.
- Reports show statements without their values.

## Development

```
cargo test                          # quick tests
cargo test -- --include-ignored     # all tests, needs Docker
```

Support for a new framework needs one data file and one small app: see [adding a preset](guide/adding-a-preset.md). `presets/` has the data files, and `examples/` has a small app for each. This runs one of them with three different migrations and compares the results with the expected exit codes and number of breaks:

```
bash scripts/try-example.sh target/debug/schemagap examples/django-app shop/migrations \
  0002_drop_nick:1:3 0002_add_order_name:1:1 0002_add_note:0:0
```

## License

[MIT](LICENSE)
