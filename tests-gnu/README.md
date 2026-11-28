# tests-gnu: compatibility checks against GNU tools

These scripts compare `winbox` with the real GNU tools that ship with Git for Windows (`/usr/bin` in Git Bash). They complement `cargo test`: they check behavior byte for byte against the reference implementation, not just against expectations written by hand.

Build first: `cargo build --offline --release`. Then run from **Git Bash**, always passing an **absolute** path to the exe (the scripts `cd` into temporary directories):

| Script | What it does | Expected result |
|---|---|---|
| `difftest.sh` | 151 differential cases (sed, awk, diff, patch, column, xxd, gzip, dd, timeout…). Each side runs on an isolated copy of the fixtures. | `PASS=151 FAIL=0` |
| `hidden2.sh` | 53 extra differential cases (diff -r/-c, patch -p1/-R/-b, gzip -r/-l, xxd -s/-o, column, dd, timeout). | `DIFF=3` (known differences, see below) |
| `smoke.sh` | 79 checks for commands with no GNU reference (ps, lsof, lsblk, free, chmod→ACL, ss, ip, nc, rsync, tree, DOS fallback, multi-call via hard link). | `PASS=79 FAIL=0` |

```bash
bash tests-gnu/difftest.sh D:/winbox/target/release/winbox.exe
bash tests-gnu/hidden2.sh  D:/winbox/target/release/winbox.exe
bash tests-gnu/smoke.sh    D:/winbox/target/release/winbox.exe
```

**Check the harness itself:** `bash tests-gnu/difftest.sh env` runs GNU against GNU and must report `FAIL=0`. If it doesn't, the bug is in the test, not in winbox.

## Accepted differences in `hidden2.sh`

- `diff -y` (side by side): not implemented.
- `gunzip -c missing`: GNU prints `gzip:` because its gunzip is a script that calls gzip. winbox prints `gunzip:`.
- `timeout -s KILL`: the exit status matches (137). The only difference is the `Killed` notice that bash itself prints.

## Post-install scripts (PowerShell / cmd)

- `post_install_ps.ps1`: in a new PowerShell session with the PATH read from the registry, shows how each command resolves (winbox versus System32 and aliases) and runs basic cases.
- `post_install_cmd.bat`: the same checks in `cmd.exe`.
- `install_cycle.ps1`: runs `uninstall` → `install` → `install`. At every step it checks that `HKCU\Environment\Path` stays `REG_EXPAND_SZ`, that `%LOCALAPPDATA%\agy\bin` stays literal, and that no other PATH entry changes. **It changes the real installation**; run it only on purpose.
