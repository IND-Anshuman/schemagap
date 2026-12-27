# Fixing a failure

schemagap found a statement of the old release that fails on the new schema. While you deploy, or after you roll back the app, users of the old release would see that error.

The way out is nearly always the same: **split the change over two releases.** First add what the new code needs, then switch the code, and only then remove what the old code needed.

## Remove a column or table

1. Release 1: change the code so that it no longer uses the column. Keep the column.
2. Release 2: drop the column.

**Django:** `SeparateDatabaseAndState` removes the field from the models in release 1, while the column stays. If the column is required, first let it be empty or give it a database default. Otherwise the new code cannot add rows.

**Rails:** put the column in `ignored_columns` in release 1. Use the exact name of the column: `owner_id`, not `owner`. Rails does not complain about a name that does not exist.

## Rename a column

A rename is an add and a remove.

1. Release 1: add the new column. Write to both, and read the old one. Copy the existing values.
2. Release 2: read and write only the new one.
3. Release 3: drop the old one.

Often the cheaper choice is to keep the old name in the database and rename only in the code: `db_column` in Django, `alias_attribute` in Rails, `@map` in Prisma.

## Add a required column

The old code does not know the column, so its inserts fail. Do one of these:

- Give the column a default **in the database**: `db_default` in Django 5 and later, `default:` in a Rails migration, `@default` in Prisma. A plain `default=` in Django exists only in the code, so it does not help the old release.
- Or let the column be empty in release 1, and make it required in release 2.

## Change a type, make a column shorter, or add a rule

1. Release 1: deploy code that only writes values that fit the new type or rule.
2. Release 2: change the type or add the rule.

If the types are too different, add a new column and treat it as a rename.

## An optional column that breaks a query

If a new column has the same name as a column of another table, an old query with a join may fail with "column reference is ambiguous". Choose another name, or first release a query that says `users.name` instead of `name`.

## The break does not matter

Maybe only a test sends the statement, or you stop the app while you migrate. [Accept the break](../README.md#accept-a-break) with a reason and an end date.
