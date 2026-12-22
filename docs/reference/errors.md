# Error codes

`cargo prebind` reports failures as `PREBIND-E###` on stderr. The first digit
groups the failing command area:

| Code | Command area |
|---|---|
| PREBIND-E100 | usage error or `explain` |
| PREBIND-E101 | `new`, `init` |
| PREBIND-E102 | `check`, `doctor`, `install` |
| PREBIND-E103 | `run` |
| PREBIND-E104 | `update`, `rollback`, `outdated` |
| PREBIND-E105 | `dev` |
| PREBIND-E107 | `add`, `remove` |
| PREBIND-E111 | `export`, `generate`, `import`, `diff`, `recipe`, `test` |
| PREBIND-E112 | `cache`, `fetch` |
| PREBIND-E113 | `build`, `verify`, `inspect` |
| PREBIND-E114 | `tree`, `info` |
| PREBIND-E115 | `bench` |
| PREBIND-E116 | `sdk`, `catalog` |
| PREBIND-E117 | `compose` |
| PREBIND-E199 | any other command |

`cargo prebind explain PREBIND-E###` prints the same mapping. The error text
after the code is the underlying IO or validation error.
