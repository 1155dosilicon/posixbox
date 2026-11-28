# tests-gnu: compatibilidade com as ferramentas GNU

Estes scripts comparam o `posixbox` com as **ferramentas GNU reais** que vêm com o Git for Windows (`/usr/bin` no Git Bash). Eles complementam o `cargo test`: verificam o comportamento byte a byte contra a implementação de referência, não só contra expectativas escritas à mão.

Todos saem com código ≠ 0 se algo falhar; o CI (`.github/workflows/ci.yml`) roda os três a cada push. Compile antes com `cargo build --release`. Depois rode no **Git Bash**, sempre passando o caminho **absoluto** do exe, porque os scripts mudam para diretórios temporários:

| Script | O que faz | Resultado esperado |
|---|---|---|
| `difftest.sh` | 162 casos diferenciais (sed, awk, diff incluindo `-y`, patch, column, xxd, gzip, dd, timeout…). Cada lado roda numa cópia isolada das fixtures. | `PASS=162 FAIL=0` |
| `hidden2.sh` | 53 casos diferenciais extras (diff -r/-c, patch -p1/-R/-b, gzip -r/-l, xxd -s/-o, column, dd, timeout). | `DIFF=0 KNOWN=2` (diferenças conhecidas, ver abaixo) |
| `smoke.sh` | 79 checagens de comandos sem referência GNU (ps, lsof, lsblk, free, chmod→ACL, ss, ip, nc, rsync, tree, fallback DOS, multi-call via hard link). | `PASS=79 FAIL=0` |

```bash
bash tests-gnu/difftest.sh "$PWD/target/release/posixbox.exe"
bash tests-gnu/hidden2.sh  "$PWD/target/release/posixbox.exe"
bash tests-gnu/smoke.sh    "$PWD/target/release/posixbox.exe"
```

**Valide o próprio harness:** `bash tests-gnu/difftest.sh env` compara GNU contra GNU e **tem que** dar `FAIL=0`. Se não der, o erro está no teste, não no posixbox.

## Diferenças aceitas no `hidden2.sh`

- `gunzip -c inexistente`: o GNU imprime `gzip:` porque o gunzip dele é um script que chama o gzip. O posixbox imprime `gunzip:`.
- `timeout -s KILL`: o código de saída é igual (137). A única diferença é o aviso `Killed` que o próprio bash imprime.

## Scripts pós-instalação (PowerShell / cmd)

- `post_install_ps.ps1`: num PowerShell novo, com o PATH lido do registro, mostra como cada comando resolve (posixbox, System32 ou alias) e roda casos básicos.
- `post_install_cmd.bat`: as mesmas checagens no `cmd.exe`.
- `install_cycle.ps1`: roda `uninstall` → `install` → `install` com o build de `target\release`. A cada passo verifica se `HKCU\Environment\Path` continua `REG_EXPAND_SZ`, se entradas com variáveis (`%LOCALAPPDATA%\...`) continuam literais e se nenhuma outra entrada do PATH muda. **Ele altera a instalação real**; rode só de propósito.
