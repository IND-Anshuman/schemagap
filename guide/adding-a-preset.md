# Adding a preset

A preset tells schemagap how to work with one framework, so that users need no settings file. It is one data file in `presets/`. No Rust is needed, except for one line that lists the file in `src/project/preset.rs`.

Start from [`presets/rails.toml`](../presets/rails.toml), which is the shortest.

## What is in it

| Part | Meaning |
|---|---|
| `name` | Shown to the user |
| `[detect]` | The project fits if `file` exists and has the text `contains`. The project folder and the folders directly inside it are searched |
| `[[tool]]` | The first one whose `file` exists counts. `python` fills `{python}`. `setup` installs dependencies in the temporary copy of the old release |
| `[[find.NAME]]` | Reads a value out of the project with a regular expression. The first match fills `{NAME}` |
| `[commands]` | `migrate`: must run all migrations that are not applied yet, and must not change files of the project |
| `[[test]]` | The first one whose `file` exists, and has the text `contains` if that is given, provides the test command. With `also`, a second file must exist too |
| `[env]` | Variables for the migrate and test commands |
| `[paths]` | Like `[env]`, for lists of folders. The value is put in front of what is there already |
| `[files]` | Files to write to a temporary folder, `{files}` |
| `migration_files` | A folder with files called `VERSION_name`, if the framework notes only the version |

## Placeholders

- Everywhere: `{root}` (full path of the project), `{app}` (the folder that was detected), `{cd}` (`cd "app" && `, or nothing), `{files}`, `{python}`, `{venv_python}` and your own `[[find]]` names
- Only in `[env]`: `{url}`, `{host}`, `{port}`, `{user}`, `{password}`, `{database}`

## Two things to know

- The framework's table of applied migrations must be in the list `MIGRATION_TABLES` in `src/capture/shapes.rs`. schemagap uses it to tell migrations from tests, and to name the migration that causes a break.
- If a framework gives you no way to change the database address with a variable, do what the Django preset does: add a small settings file in `[files]` that loads the project's own settings and changes only the address.

## Testing it

Add a small app to `examples/` with a `prepare.sh` that installs its dependencies, and a `changes` folder: one migration that drops a column, one that adds a required column, and one that adds an optional column. Then run:

```
bash scripts/try-example.sh PATH_TO_SCHEMAGAP examples/YOUR_APP MIGRATIONS_FOLDER NAME:EXIT_CODE:BREAKS ...
```
