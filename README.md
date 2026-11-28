# winbox

Suíte nativa em **Rust (Windows x86_64)** no formato de binário único *multi-call* (`winbox.exe`) com **41 ferramentas Linux/POSIX** que não existem no Windows nem no **Microsoft Coreutils for Windows** (`Microsoft.Coreutils`).

O comportamento é validado byte a byte contra as ferramentas GNU (veja [Testes de compatibilidade GNU](#testes-de-compatibilidade-gnu)).

## Comandos incluídos (41)

| Grupo | Comandos |
|---|---|
| **Texto, diff e binário (11)** | `sed`, `awk`, `diff`, `patch`, `column`, `rev`, `dos2unix`, `unix2dos`, `strings`, `xxd`, `hexdump` |
| **Processos e sistema (12)** | `uname`, `id`, `groups`, `free`, `lscpu`, `lsblk`, `lsof`, `ps`, `pgrep`, `pkill`, `kill`, `timeout` |
| **Arquivos e terminal (11)** | `tree`, `which`, `file`, `watch`, `less`, `more`, `dd`, `sync`, `shred`, `chmod`, `time` |
| **Rede e compressão (7)** | `ss`, `ip`, `nc`, `gzip`, `gunzip`, `zcat`, `rsync` |

## Segurança e compatibilidade com o Windows

- **Só user-mode, binário standalone:** usa apenas APIs Win32 documentadas (`windows-sys`) e importa somente DLLs do próprio Windows (`kernel32`, `advapi32`, `user32`, `shell32`, `combase`, `ntdll`, `msvcrt`, `bcryptprimitives`, `iphlpapi`, `rstrtmgr`, `ws2_32`, `pdh`). Não instala drivers e não altera `C:\Windows\System32` nem `HKLM`.
- **Detecção automática de sintaxe Windows (fallback DOS):**
  - `timeout`: a sintaxe DOS (`/t`, `/nobreak`, `/?` ou `timeout 5` sem comando) vai para `System32\timeout.exe`. A sintaxe Linux (`timeout 5s comando args`) usa **Job Objects** do Win32, que encerram o processo e toda a árvore de filhos. Os códigos de saída seguem o GNU: `124` ao estourar o tempo, `137` com `-s KILL`, `127` para comando inexistente.
  - `tree`: as flags DOS (`/F`, `/A`, `/?`) vão para `System32\tree.com`. As flags Linux (`-L`, `-a`, `-d`, `-h`, `-I`, `-P`, `--dirsfirst`) rodam no próprio winbox.
  - `more`: as flags DOS (`/E`, `/C`, `/P`, `/S`, `/T`, `/?`) vão para `System32\more.com`. A sintaxe POSIX usa o paginador interno.
  - `time`: no `cmd.exe`, `time /t` continua sendo o built-in. `time [-p] comando` mede os tempos real, user e kernel.
- **Aliases do PowerShell (`diff`, `ps`, `kill`):** esses comandos não existem no System32, então funcionam direto no `cmd.exe`. No PowerShell os aliases padrão (`Compare-Object`, `Get-Process`, `Stop-Process`) continuam valendo, a menos que você ative a integração opcional (veja abaixo).
- **PowerShell 5.1:** quando o console está em UTF-8, o PowerShell 5.1 injeta um BOM no stdin de qualquer programa nativo que recebe um pipe. As ferramentas de texto (`sed`, `awk`, `column`, `rev`, `less`, `diff -`, `patch`) descartam esse BOM. As ferramentas binárias (`xxd`, `gzip`, `dd`…) preservam os bytes exatamente.
- **Mensagens de erro POSIX:** erros de E/S usam o texto POSIX (`No such file or directory`, `Permission denied`…), qualquer que seja o idioma do Windows, para que scripts possam fazer `grep` nelas.

## Compilar

Requer o toolchain Rust do [Anvil](../anvil-ai) (ou qualquer Rust com target `x86_64-pc-windows-gnu`). Todas as dependências estão no cache offline.

```powershell
cargo build --offline --release
# Resultado: target\release\winbox.exe (~3,6 MB, sem DLLs externas)
```

Para usar sem instalar nada: `.\target\release\winbox.exe <comando> [args]`, por exemplo `winbox.exe uname -a` ou `winbox.exe sed 's/a/b/' arquivo`.

## Instalação

A instalação é **por usuário, não precisa de admin e é totalmente reversível**.

```powershell
# 1. (opcional) Auditar colisões antes de instalar
.\target\release\winbox.exe doctor

# 2. Instalar
.\target\release\winbox.exe install

# 3. Abrir um terminal NOVO (o PATH só é recarregado em processos novos)
uname -a
```

O `install` faz o seguinte:

1. Copia `winbox.exe` para `%LOCALAPPDATA%\Programs\winbox\bin` e cria um **hard link NTFS** por comando (`sed.exe`, `awk.exe`, …). Todos apontam para a mesma cópia, sem ocupar espaço extra. O comando é escolhido pelo nome do executável (`argv[0]`).
2. Adiciona essa pasta ao **final** do PATH do usuário (`HKCU\Environment\Path`) e avisa o sistema (`WM_SETTINGCHANGE`). O valor continua `REG_EXPAND_SZ`, então entradas como `%LOCALAPPDATA%\...` continuam sendo expandidas, e as outras entradas não são alteradas. Rodar de novo não duplica a entrada.
3. Grava um manifesto (`installed.json`) para que a desinstalação seja limpa.
4. **Pula** comandos que outro programa já fornece no PATH (por exemplo `Microsoft.Coreutils`), a menos que você use `--force`.

> **Rode `install` e `doctor` pelo PowerShell ou pelo cmd, não pelo Git Bash.** O Git Bash coloca `C:\Program Files\Git\usr\bin` no PATH, então ~22 comandos parecem "já existir" e seriam pulados, embora não estejam no PATH normal do Windows.

Opções úteis:

```powershell
winbox install --only sed,awk,xxd      # instala só esses comandos
winbox install --skip ps,kill          # instala todos menos esses
winbox install --dir D:\tools\winbox   # usa outra pasta
winbox install --no-path               # não mexe no PATH (você adiciona manualmente)
winbox install --force                 # cria shims mesmo para comandos que outro programa já fornece
```

Para atualizar depois de recompilar, rode `.\target\release\winbox.exe install --force` de novo. A cópia e os links são substituídos.

### Precedência: `tree`, `timeout` e `more`

O Windows sempre procura no PATH do sistema antes do PATH do usuário. Por isso, depois da instalação, `tree`, `timeout` e `more` ainda abrem as versões do System32. Isso é intencional: scripts `.bat` e instaladores que usam `timeout /t 5` ou `tree /F` continuam funcionando. Para usar as versões Linux:

- direto: `winbox tree -L 2`, `winbox timeout 5s cmd`
- ou ative a integração do shell. Ela coloca o winbox **no início** do PATH só na sessão interativa, e o fallback DOS continua cobrindo `tree /A` e `timeout /t`:

```powershell
# PowerShell (só na sessão atual). Atenção: o "| Out-String" é obrigatório
winbox init powershell | Out-String | Invoke-Expression

# Permanente: acrescenta ao seu perfil (cria a pasta do perfil se ainda não existir)
New-Item -ItemType Directory -Force (Split-Path $PROFILE) | Out-Null
winbox init powershell | Out-File -Append -Encoding utf8 $PROFILE
```

```bat
:: cmd.exe
winbox init cmd > "%USERPROFILE%\winbox-init.cmd"
call "%USERPROFILE%\winbox-init.cmd"
```

A integração do PowerShell também cria wrappers para `diff`, `ps` e `kill`. Com sintaxe POSIX (`ps aux`, `ps -ef`, `kill -9 1234`, `diff -u a b`) eles chamam o winbox. Com objetos ou pipelines do PowerShell eles chamam o cmdlet original. Atenção: `ps` **sem argumentos** passa a chamar o `ps` do winbox (texto) em vez de `Get-Process` (objetos). Para obter objetos, use `Get-Process`.

### Gerenciar e desinstalar

```powershell
winbox list                # catálogo com a política de colisão de cada comando
winbox doctor              # como cada comando resolve no PATH atual
winbox disable more        # remove o shim de um comando
winbox enable more         # recria o shim
winbox uninstall           # remove todos os shims e tira a pasta do PATH
```

## Testes

```powershell
cargo fmt --all --check
cargo clippy --offline --all-targets -- -D warnings
cargo test --offline       # testes unitários + E2E (crates/winbox-cli/tests/e2e.rs)
```

Os testes não tocam no PATH real. O teste de registro usa uma chave temporária (`HKCU\Software\winbox-test-<pid>`) e a apaga ao terminar.

### Testes de compatibilidade GNU

A pasta [`tests-gnu/`](tests-gnu/README.md) compara o winbox com as **ferramentas GNU reais** que vêm com o Git for Windows. Rode no **Git Bash**, depois do build release, sempre com **caminho absoluto**:

```bash
bash tests-gnu/difftest.sh D:/winbox/target/release/winbox.exe   # esperado: PASS=151 FAIL=0
bash tests-gnu/hidden2.sh  D:/winbox/target/release/winbox.exe   # esperado: DIFF=3 (diferenças conhecidas)
bash tests-gnu/smoke.sh    D:/winbox/target/release/winbox.exe   # esperado: PASS=79 FAIL=0
```

| Script | Cobre |
|---|---|
| `difftest.sh` | 151 casos diferenciais: sed, awk, diff, patch, column, xxd, gzip, dd, timeout. Cada lado (GNU e winbox) roda numa cópia isolada das fixtures. |
| `hidden2.sh` | 53 casos extras: `diff -r/-c/-N`, `patch -p1/-R/-b/-o`, `gzip -r/-l/-t`, `xxd -s/-o`, column, dd, timeout. |
| `smoke.sh` | 79 checagens de comandos sem referência GNU: ps, lsof, lsblk, free, `chmod`→ACL, ss, ip, nc, rsync, tree, fallback DOS e multi-call via hard link. |

Para validar o próprio harness, rode `bash tests-gnu/difftest.sh env`. Ele compara GNU contra GNU e **tem que** dar `FAIL=0`.

Depois de instalar, os scripts `tests-gnu/post_install_ps.ps1` e `tests-gnu/post_install_cmd.bat` mostram como cada comando resolve e rodam casos básicos em shells novos. `tests-gnu/install_cycle.ps1` testa `uninstall` → `install` e verifica se o PATH continua íntegro. **Ele modifica a instalação real.**

## Limitações conhecidas

- `diff -y` / `--side-by-side` não está implementado.
- `awk` imprime `inf` (POSIX/mawk) onde o gawk imprime `+inf`, e conta `length()` em caracteres UTF-8 (o gawk em locale C conta bytes). Literais como `017` são decimais (POSIX), não octais (extensão do gawk).
- `sed` não implementa o comando `e` (executar comando) do GNU.
- No Windows não existem sinais POSIX. Com `TERM` ou `INT`, o `kill` envia `WM_CLOSE` às janelas do processo e espera 500 ms antes de forçar com `TerminateProcess`. Processos de console sem janela são encerrados direto. O `timeout -k` não tem efeito, porque o encerramento do Job Object já é imediato.
- `ps`, `free`, `lsblk` etc. mostram o que as APIs do Windows expõem sem admin. Para processos protegidos, alguns campos aparecem como `0` ou `?`.
