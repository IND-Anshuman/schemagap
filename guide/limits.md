# What schemagap cannot see

**A clean result does not prove that a deploy is safe.** It means that no statement sent by the old tests newly failed.

| Not seen | Why | What to do |
|---|---|---|
| Code that the old tests do not run | There is no statement to try | Add a test for important queries |
| Tests that do not use Postgres | Nothing reaches the log | Exit code 2 or 3 says so |
| New unique rules | One insert alone cannot be a duplicate | The report lists them. Think about what the old code writes |
| New foreign keys | The tables are empty | The report lists them |
| New row-level security policies | The check runs as a superuser | The report lists them |
| `COPY`, cursors, several statements sent as one | They cannot be tried one by one | The report counts them |
| Changes in meaning, such as a price that is now in cents | The statement still works | Review |
| Locks and slow migrations | The tables are empty | Use a migration linter, such as [squawk](https://github.com/sbdchd/squawk) |

## Breaks that do not matter

schemagap does not know who sent a statement. If only a test creates a certain row, a new required column in that table is reported, although no user would notice. [Accept such a break](../README.md#accept-a-break) with a reason.

## Not tested yet

- Running checks on macOS. The quick tests pass there, but not the ones that need Docker
- Rails with `db/structure.sql`
- Projects with more than one database

With `--old`, files that Git ignores, such as `.env`, are missing from the copy of the old release. Put what your tests need into `[env]` in `schemagap.toml`.
