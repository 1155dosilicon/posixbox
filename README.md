# posixbox

[![CI](https://github.com/1155dosilicon/posixbox/actions/workflows/ci.yml/badge.svg)](https://github.com/1155dosilicon/posixbox/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/1155dosilicon/posixbox)](https://github.com/1155dosilicon/posixbox/releases/latest)

Suíte nativa em **Rust (Windows x86_64)** no formato de binário único *multi-call* (`posixbox.exe`) com **41 ferramentas Linux/POSIX** que não existem no Windows nem no **Microsoft Coreutils for Windows** (`Microsoft.Coreutils`).

O comportamento é validado byte a byte contra as ferramentas GNU a cada commit (veja [Testes de compatibilidade GNU](#testes-de-compatibilidade-gnu)).

**Instalação rápida** (PowerShell, sem admin):

```powershell
irm https://raw.githubusercontent.com/1155dosilicon/posixbox/main/install.ps1 | iex
```

Depois abra um terminal novo e use `sed`, `awk`, `uname -a`, `free -h`, `lsof`… Para desinstalar: `posixbox uninstall`.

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
  - `tree`: as flags DOS (`/F`, `/A`, `/?`) vão para `System32\tree.com`. As flags Linux (`-L`, `-a`, `-d`, `-h`, `-I`, `-P`, `--dirsfirst`) rodam no próprio posixbox.
  - `more`: as flags DOS (`/E`, `/C`, `/P`, `/S`, `/T`, `/?`) vão para `System32\more.com`. A sintaxe POSIX usa o paginador interno.
  - `time`: no `cmd.exe`, `time /t` continua sendo o built-in. `time [-p] comando` mede os tempos real, user e kernel.
- **Aliases do PowerShell (`diff`, `ps`, `kill`):** esses comandos não existem no System32, então funcionam direto no `cmd.exe`. No PowerShell os aliases padrão (`Compare-Object`, `Get-Process`, `Stop-Process`) continuam valendo, a menos que você ative a integração opcional (veja abaixo).
- **PowerShell 5.1:** quando o console está em UTF-8, o PowerShell 5.1 injeta um BOM no stdin de qualquer programa nativo que recebe um pipe. As ferramentas de texto (`sed`, `awk`, `column`, `rev`, `less`, `diff -`, `patch`) descartam esse BOM. As ferramentas binárias (`xxd`, `gzip`, `dd`…) preservam os bytes exatamente.
- **Mensagens de erro POSIX:** erros de E/S usam o texto POSIX (`No such file or directory`, `Permission denied`…), qualquer que seja o idioma do Windows, para que scripts possam fazer `grep` nelas.
- **Execução de comandos como no `execvp`:** `timeout`, `time`, `watch -x` e o `system()`/pipes do `awk` procuram o programa **na ordem do PATH**. Sozinho, o `CreateProcess` do Windows consulta o System32 antes do PATH, e `timeout 5 find` cairia no `find.exe` do DOS, ou `timeout 5 bash` no lançador do WSL, mesmo com outra versão antes no PATH.

## Compilar

Requer Rust stable no Windows x86_64. É testado com os targets `x86_64-pc-windows-msvc` (CI e releases, com CRT estático) e `x86_64-pc-windows-gnu`.

```powershell
cargo build --release
# Resultado: target\release\posixbox.exe (~3,6 MB, sem DLLs externas)
```

Sem internet, com as dependências já no cache do Cargo (por exemplo um toolchain offline), acrescente `--offline` aos comandos `cargo`.

Para usar sem instalar nada: `.\target\release\posixbox.exe <comando> [args]`, por exemplo `posixbox.exe uname -a` ou `posixbox.exe sed 's/a/b/' arquivo`.

## Instalação

A instalação é **por usuário, não precisa de admin e é totalmente reversível**.

**Versão pronta (recomendado).** O script baixa o `posixbox.exe` da [última release](https://github.com/1155dosilicon/posixbox/releases/latest), confere o SHA-256 e roda o `posixbox install`:

```powershell
irm https://raw.githubusercontent.com/1155dosilicon/posixbox/main/install.ps1 | iex
```

Se preferir fazer à mão: baixe o `posixbox.exe` da release, confira o hash com o `posixbox.exe.sha256` e rode `.\posixbox.exe install`.

**A partir do código-fonte:**

```powershell
# 1. (opcional) Auditar colisões antes de instalar
.\target\release\posixbox.exe doctor

# 2. Instalar
.\target\release\posixbox.exe install

# 3. Abrir um terminal NOVO (o PATH só é recarregado em processos novos)
uname -a
```

O `install` faz o seguinte:

1. Copia `posixbox.exe` para `%LOCALAPPDATA%\Programs\posixbox\bin` e cria um **hard link NTFS** por comando (`sed.exe`, `awk.exe`, …). Todos apontam para a mesma cópia, sem ocupar espaço extra. O comando é escolhido pelo nome do executável (`argv[0]`).
2. Adiciona essa pasta ao **final** do PATH do usuário (`HKCU\Environment\Path`) e avisa o sistema (`WM_SETTINGCHANGE`). O valor continua `REG_EXPAND_SZ`, então entradas como `%LOCALAPPDATA%\...` continuam sendo expandidas, e as outras entradas não são alteradas. Rodar de novo não duplica a entrada.
3. Grava um manifesto (`installed.json`) para que a desinstalação seja limpa.
4. **Pula** comandos que outro programa já fornece no PATH (por exemplo `Microsoft.Coreutils`), a menos que você use `--force`.

> **Rode `install` e `doctor` pelo PowerShell ou pelo cmd, não pelo Git Bash.** O Git Bash coloca `C:\Program Files\Git\usr\bin` no PATH, então ~22 comandos parecem "já existir" e seriam pulados, embora não estejam no PATH normal do Windows.

Opções úteis:

```powershell
posixbox install --only sed,awk,xxd      # instala só esses comandos
posixbox install --skip ps,kill          # instala todos menos esses
posixbox install --dir D:\tools\posixbox   # usa outra pasta
posixbox install --no-path               # não mexe no PATH (você adiciona manualmente)
posixbox install --force                 # cria shims mesmo para comandos que outro programa já fornece
```

Para atualizar depois de recompilar, rode `.\target\release\posixbox.exe install --force` de novo. A cópia e os links são substituídos.

### Precedência: `tree`, `timeout` e `more`

O Windows sempre procura no PATH do sistema antes do PATH do usuário. Por isso, depois da instalação, `tree`, `timeout` e `more` ainda abrem as versões do System32. Isso é intencional: scripts `.bat` e instaladores que usam `timeout /t 5` ou `tree /F` continuam funcionando. Para usar as versões Linux:

- direto: `posixbox tree -L 2`, `posixbox timeout 5s cmd`
- ou ative a integração do shell. Ela coloca o posixbox **no início** do PATH só na sessão interativa, e o fallback DOS continua cobrindo `tree /A` e `timeout /t`:

```powershell
# PowerShell (só na sessão atual). Atenção: o "| Out-String" é obrigatório
posixbox init powershell | Out-String | Invoke-Expression

# Permanente: acrescenta ao seu perfil (cria a pasta do perfil se ainda não existir)
New-Item -ItemType Directory -Force (Split-Path $PROFILE) | Out-Null
posixbox init powershell | Out-File -Append -Encoding utf8 $PROFILE
```

```bat
:: cmd.exe
posixbox init cmd > "%USERPROFILE%\posixbox-init.cmd"
call "%USERPROFILE%\posixbox-init.cmd"
```

A integração do PowerShell também cria wrappers para `diff`, `ps` e `kill`. Com sintaxe POSIX (`ps aux`, `ps -ef`, `kill -9 1234`, `diff -u a b`) eles chamam o posixbox. Com objetos ou pipelines do PowerShell eles chamam o cmdlet original. Atenção: `ps` **sem argumentos** passa a chamar o `ps` do posixbox (texto) em vez de `Get-Process` (objetos). Para obter objetos, use `Get-Process`.

### Gerenciar e desinstalar

```powershell
posixbox list                # catálogo com a política de colisão de cada comando
posixbox doctor              # como cada comando resolve no PATH atual
posixbox disable more        # remove o shim de um comando
posixbox enable more         # recria o shim
posixbox uninstall           # remove todos os shims e tira a pasta do PATH
```

## Uso com agentes de IA

Agentes de código (Claude Code, Codex, Gemini/Antigravity, Cursor…) foram treinados principalmente com comandos Linux. No Windows eles rodam no **PowerShell** ou no **Git Bash**, e o posixbox ajuda de forma diferente em cada um:

| Ambiente do agente | O que o posixbox acrescenta |
|---|---|
| **PowerShell / cmd** | Quase tudo: `sed -i`, `awk`, `diff -u`, `patch`, `xxd`, `gzip`… passam a existir de verdade, e o agente não precisa traduzir para cmdlets. Combinado com o `Microsoft.Coreutils` (`grep`, `head`, `ls`…), cobre o vocabulário Linux típico. |
| **Git Bash** | O Git já traz sed/awk/diff do GNU, mas **não enxerga o Windows**: `ps`/`kill` só veem processos do MSYS, e `lsof`, `ss`, `free`, `pgrep`, `pkill`, `lscpu`, `lsblk`, `ip` nem existem. O posixbox preenche esse buraco. |

É aqui que ele tem uma vantagem que o **WSL não tem**: o WSL2 roda numa VM, o `ps` dele não vê os processos do Windows e a rede é separada. O posixbox opera direto sobre processos, portas, discos e ACLs do Windows. Para projetos que **rodam em Linux** (deploy, Docker, toolchains Linux), use WSL ou um container: o posixbox não é um shell nem um ambiente Linux.

### Trecho para o `CLAUDE.md` / `AGENTS.md` / `GEMINI.md`

O agente só usa o que sabe que existe. Cole isto no arquivo de instruções do projeto ou no global:

````markdown
## Ferramentas POSIX no Windows (posixbox)

Esta máquina tem o posixbox instalado (no PATH). Use estes comandos para inspecionar
o Windows real (processos, portas, memória, discos) em vez de improvisar com cmdlets:

- Quem está usando uma porta: `lsof -i :3000` ou `ss -tlnp` (mostram PID e programa)
- Processos pela linha de comando: `pgrep -af vite`; encerrar: `pkill -f vite`
  (o pgrep/pkill do posixbox nunca casa com o próprio shell que o chamou)
- Qual processo trava um arquivo: `lsof C:\caminho\arquivo`
- Memória, CPU e discos: `free -h`, `lscpu`, `lsblk`; rede: `ip -br addr`, `ip route`
- Limite de tempo para algo que pode travar: `posixbox timeout 120s <comando>`
  (código 124 ao estourar; encerra a árvore de processos inteira)
- Texto: `sed`, `awk`, `diff -u`, `patch`, `xxd`, `column -t` (iguais ao GNU)

Cuidados:
- Git Bash: `ps` e `kill` são os do MSYS e só veem processos do Git Bash. Para processos
  do Windows use `posixbox ps aux` e `posixbox kill <PID>`.
- PowerShell: `ps`, `kill` e `diff` são aliases de cmdlets. Use `posixbox ps aux`,
  `posixbox kill <PID>`, `posixbox diff -u a b`.
- cmd/PowerShell: `tree`, `timeout` e `more` são os do Windows. Use `posixbox tree -L 2`
  e `posixbox timeout 60s <comando>`.
- Windows PowerShell 5.1 perde aspas duplas dentro de argumentos de programas nativos
  (ex.: `awk '{print "x"}'`). Ponha o programa num arquivo (`awk -f prog.awk`, `sed -f`)
  ou use o PowerShell 7.3+.
````

### Diferença proposital em relação ao procps: `pgrep -f` / `pkill -f`

Agentes executam cada comando dentro de um shell (`bash -c "... pkill -f vite ..."`), então a linha de comando **do próprio shell** contém o padrão. No Linux, o `pkill -f vite` do procps casaria com esse shell e o mataria junto, uma armadilha clássica. Com `-f`, o posixbox ignora os processos ancestrais de quem o chamou (shell, terminal, agente) e as cópias exatas da linha de comando deles. Essas cópias são os processos "stub" que o Git Bash cria para emular `fork`. Sem `-f`, casando só pelo nome (`pgrep bash`), o comportamento é o mesmo do procps.

## Testes

```powershell
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test       # testes unitários + E2E (crates/posixbox-cli/tests/e2e.rs)
```

Os testes não tocam no PATH real. O teste de registro usa uma chave temporária (`HKCU\Software\posixbox-test-<pid>`) e a apaga ao terminar.

### Testes de compatibilidade GNU

A pasta [`tests-gnu/`](tests-gnu/README.md) compara o posixbox com as **ferramentas GNU reais** que vêm com o Git for Windows. Rode no **Git Bash**, depois do build release, sempre com **caminho absoluto**:

```bash
bash tests-gnu/difftest.sh "$PWD/target/release/posixbox.exe"   # esperado: PASS=162 FAIL=0
bash tests-gnu/hidden2.sh  "$PWD/target/release/posixbox.exe"   # esperado: DIFF=0 KNOWN=2
bash tests-gnu/smoke.sh    "$PWD/target/release/posixbox.exe"   # esperado: PASS=79 FAIL=0
```

Todos saem com código ≠ 0 se algo falhar, e o CI roda os três a cada push.

| Script | Cobre |
|---|---|
| `difftest.sh` | 162 casos diferenciais: sed, awk, diff (incluindo `-y`), patch, column, xxd, gzip, dd, timeout. Cada lado (GNU e posixbox) roda numa cópia isolada das fixtures. |
| `hidden2.sh` | 53 casos extras: `diff -r/-c/-N`, `patch -p1/-R/-b/-o`, `gzip -r/-l/-t`, `xxd -s/-o`, column, dd, timeout. |
| `smoke.sh` | 79 checagens de comandos sem referência GNU: ps, lsof, lsblk, free, `chmod`→ACL, ss, ip, nc, rsync, tree, fallback DOS e multi-call via hard link. |

Para validar o próprio harness, rode `bash tests-gnu/difftest.sh env`. Ele compara GNU contra GNU e **tem que** dar `FAIL=0`.

Depois de instalar, os scripts `tests-gnu/post_install_ps.ps1` e `tests-gnu/post_install_cmd.bat` mostram como cada comando resolve e rodam casos básicos em shells novos. `tests-gnu/install_cycle.ps1` testa `uninstall` → `install` e verifica se o PATH continua íntegro. **Ele modifica a instalação real.**

## Limitações conhecidas

- O texto é tratado como UTF-8. O `diff -y` corta as colunas por caractere e o `awk` conta `length()` em caracteres. O GNU em locale C conta bytes e pode cortar um caractere acentuado ao meio.
- O `awk` imprime `inf` (POSIX/mawk) onde o gawk imprime `+inf`. Literais como `017` são decimais (POSIX), não octais (extensão do gawk).
- `sed` não implementa o comando `e` (executar comando) do GNU.
- No Windows não existem sinais POSIX. Com `TERM` ou `INT`, o `kill` envia `WM_CLOSE` às janelas do processo e espera 500 ms antes de forçar com `TerminateProcess`. Processos de console sem janela são encerrados direto. O `timeout -k` não tem efeito, porque o encerramento do Job Object já é imediato.
- `ps`, `free`, `lsblk` etc. mostram o que as APIs do Windows expõem sem admin. Para processos protegidos, alguns campos aparecem como `0` ou `?`.
