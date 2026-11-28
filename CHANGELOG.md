# Changelog

## v0.1.1 (2026-11-28)

- `pgrep -f`, `pkill -f`, `ps -o args` e a coluna COMMAND de `ps aux`/`ps -ef` agora usam a **linha de comando completa** do processo, lida com `NtQueryInformationProcess`, sem admin. Antes só existia o caminho do executável, então `pgrep -f http.server` não achava `python -m http.server`.
- `pgrep -f` / `pkill -f` ignoram os processos ancestrais de quem os chamou e os stubs de fork do Git Bash. Sem isso, um `pkill -f PADRÃO` rodado por um shell ou agente de IA matava o próprio shell, porque a linha de comando dele contém o padrão.
- README: seção "Uso com agentes de IA", com um trecho pronto para `CLAUDE.md` / `AGENTS.md`.

## v0.1.0 (2026-11-28)

Primeira versão pública.

- 41 ferramentas Linux/POSIX num único `posixbox.exe` multi-call:
  - Texto e binário: sed, awk, diff, patch, column, rev, dos2unix, unix2dos, strings, xxd, hexdump
  - Processos e sistema: uname, id, groups, free, lscpu, lsblk, lsof, ps, pgrep, pkill, kill, timeout
  - Arquivos e terminal: tree, which, file, watch, less, more, dd, sync, shred, chmod, time
  - Rede e compressão: ss, ip, nc, gzip, gunzip, zcat, rsync
- Instalação por usuário (sem admin) com hard links em `%LOCALAPPDATA%\Programs\posixbox\bin`. O PATH do usuário é preservado como `REG_EXPAND_SZ`.
- Instalador de uma linha (`install.ps1`) com verificação de SHA-256.
- Fallback automático para o System32 com sintaxe DOS (`tree /A`, `timeout /t`, `more /E`, `time /t`).
- `diff -y` (lado a lado) no layout do GNU diffutils.
- Programas executados por `timeout`, `time`, `watch -x` e `awk` são procurados na ordem do PATH, como no `execvp`.
- Compatibilidade com o PowerShell 5.1: o BOM injetado em pipes é descartado pelas ferramentas de texto.
- Validação: 162 casos diferenciais byte a byte contra o GNU, 53 extras, 79 smoke tests e 52 testes Rust, todos no CI.
