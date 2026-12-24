# Progress events

With `--progress json`, `export`, `refresh` and `views run` write events for a program that shows their progress, such as a desktop app. Each event is one JSON object on a line of its own on stderr. Everything else the command prints stays as it is, on stdout and stderr, so a reader takes the stderr lines that start with `{"event":` and treats the rest as text. Without the option no events are written.

```sh
fhir-pipes export --server https://fhir.example.org/fhir --type Patient --out raw/ --progress json
```

```json
{"event":"run","version":1,"command":"export"}
{"event":"progress","task":"download","item":"Patient","done":0}
{"event":"progress","task":"download","item":"Patient","done":1000,"total":2500,"fraction":0.4}
{"event":"progress","task":"download","item":"Patient","done":2500,"total":2500,"fraction":1.0}
{"event":"output","kind":"resources","name":"Patient","path":"raw/Patient.ndjson","count":2500}
{"event":"end","outcome":"succeeded","exit_code":0,"seconds":3.214}
```

## Events

| `event` | When | Fields |
|---|---|---|
| `run` | First | `version` (1), `command` (`export`, `refresh` or `views run`) |
| `steps` | `refresh`, before its first step | `steps`: the names of the steps it is going to take, in order |
| `step` | `refresh`, as a step starts and ends | `step`, `state` (`started`, `finished` or `skipped`), and `seconds` when finished |
| `progress` | A count starts, then at most five times a second, then once more if it changed since | `task`, `item`, `done`, `total`, `fraction` |
| `message` | A Bulk Data `$export` is still running on the server | `task`, `text`: the server's `X-Progress` |
| `output` | A file or table is written | `kind` (`resources` or `table`), `name`, `path`, `count` (resources or rows) |
| `end` | Last | `outcome` (`succeeded`, `failed` or `stopped`), `exit_code`, `seconds`, and `error` unless it succeeded |

The tasks of `progress` are:

| `task` | What `done` counts | `item` |
|---|---|---|
| `download` | Resources received from the server or its database | The resource type |
| `boundaries` | Boundary files of Locations that were fetched, were in the cache or failed | None |
| `views` | Resources the views have read | The resource type in `refresh`; none in `views run`, which has one count for its whole input |

## Reading them

- `total` and `fraction` are left out when they are not known. Show an indeterminate bar then. They can appear after the first events of a count.
- `fraction` is from 0 to 1. It is `done` of `total` when there is a total, and otherwise how far through the input files' bytes the command is. A server's count can be wrong, so `done` can pass `total`, or stop short of it.
- Several items can be in progress at once, since types are downloaded side by side. In `refresh`, `views` and `tiles` run at the same time.
- `done` can go down: a type whose parallel download did not work out is downloaded again as one stream. An item can also start again from 0, when an incremental download is followed by a full one.
- When a type is done, its `output` event has the final count. An incremental download counts what changed in `progress` and the whole file in `output`.
- The tables of `refresh` replace the live ones in the `publish` step, after their `output` events. `path` is where a table will be then.
- `views run` has no `output` event when it writes to stdout, and with `--db` no `progress`.
- A step that fails has no closing `step` event; `end` follows.
- An error in the options that is found before the command starts, or a second signal, ends the program without an `end` event. The exit code is always right.
- New events and fields can be added without a new `version`, so ignore the ones you don't know.
