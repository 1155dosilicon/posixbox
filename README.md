# winbox

Suíte nativa em **Rust (Windows x86_64)** no formato de binário único *multi-call* (`winbox.exe`) com **41 ferramentas Linux/POSIX** ausentes no Windows e no **Microsoft Coreutils for Windows** (`Microsoft.Coreutils`).

## Segurança e Compatibilidade com o Windows

- **100% user-mode & standalone:** usa apenas APIs Win32 documentadas (`windows-sys`) e linka apenas com DLLs padrão do próprio Windows (`kernel32.dll`, `advapi32.dll`, `iphlpapi.dll`, `rstrtmgr.dll`, `ws2_32.dll`, `msvcrt.dll`). Não instala drivers nem toca em `C:\Windows\System32` ou `HKLM`.
- **Ignora o que já existe:** `winbox install` escaneia o `PATH` atual e **pula automaticamente** qualquer comando já fornecido por outra ferramenta instalada (como `Microsoft.Coreutils`), salvo se forçado com `--force`.
- **Detecção automática de sintaxe Windows (DOS fallback):**
  - `timeout`: argumentos DOS (`/t`, `/nobreak`, `/?` ou `timeout 5`) delegam automaticamente para `C:\Windows\System32\timeout.exe`; sintaxe Linux (`timeout 5s comando args`) usa Win32 **Job Objects** (encerra o processo e toda a árvore de processos filhos).
  - `tree`: flags DOS (`/F`, `/A`, `/?`) delegam para `C:\Windows\System32\tree.com`; flags Linux (`-L`, `-a`, `-d`, `-h`, `-I`, `-P`, `--dirsfirst`) rodam nativamente.
  - `more`: flags DOS (`/E`, `/C`, `/P`, `/S`, `/T`, `/?`) delegam para `C:\Windows\System32\more.com`; sintaxe POSIX (`-s`, `-n`, `+N`, `+/PAT`) usa o paginador interativo.
  - `time`: `time /t` delega ao built-in do `cmd.exe`; `time [-p] comando` mede tempo real, user e kernel via `GetProcessTimes`.
- **Aliases do PowerShell (`diff`, `ps`, `kill`):** não existem no `System32` (funcionam direto no `cmd.exe`), e no PowerShell os aliases padrão continuam intactos por padrão. Use `winbox init powershell` para habilitar wrappers interativos inteligentes opcionais.

## Comandos Inclusos (41)

| Grupo | Comandos |
|---|---|
| **Texto, Diff & Binário (11)** | `sed`, `awk`, `diff`, `patch`, `column`, `rev`, `dos2unix`, `unix2dos`, `strings`, `xxd`, `hexdump` |
| **Processos & Sistema (12)** | `uname`, `id`, `groups`, `free`, `lscpu`, `lsblk`, `lsof`, `ps`, `pgrep`, `pkill`, `kill`, `timeout` |
| **Arquivos & Terminal (11)** | `tree`, `which`, `file`, `watch`, `less`, `more`, `dd`, `sync`, `shred`, `chmod`, `time` |
| **Rede & Compressão (7)** | `ss`, `ip`, `nc`, `gzip`, `gunzip`, `zcat`, `rsync` |

## Uso Rápido

```powershell
# Usar diretamente sem modificar o PATH:
.\target\release\winbox.exe uname -a
.\target\release\winbox.exe free -h
.\target\release\winbox.exe lscpu
.\target\release\winbox.exe lsblk
.\target\release\winbox.exe list
.\target\release\winbox.exe doctor

# Instalar shims (hard-links NTFS) em %LOCALAPPDATA%\Programs\winbox\bin (sem admin):
.\target\release\winbox.exe install

# Integração interativa opcional no PowerShell (wrappers inteligentes para diff/ps/kill):
winbox init powershell | Invoke-Expression

# Ligar / desligar comandos individuais ou desinstalar 100%:
winbox disable more
winbox enable more
winbox uninstall
```

## Compilar e Testar

```powershell
cargo test
cargo clippy --all-targets -- -D warnings
cargo build --release
```
