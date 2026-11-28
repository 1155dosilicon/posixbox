# Post-install check in a fresh PowerShell, PATH rebuilt from the registry.
$env:Path = [Environment]::GetEnvironmentVariable('Path','Machine') + ';' + [Environment]::GetEnvironmentVariable('Path','User')

"--- resolucao (Get-Command)"
foreach ($c in 'sed','awk','uname','free','lsof','ss','ip','gzip','rsync','tree','timeout','more','ls','cat','ps','diff','kill','where','sort','find') {
    $r = Get-Command $c -ErrorAction SilentlyContinue | Select-Object -First 1
    "{0,-8} {1,-12} {2}" -f $c, $r.CommandType, $(if ($r.Source) { $r.Source } else { $r.Definition })
}

"--- execucao"
uname -a
'hello world' | sed 's/world/posixbox/'
'a 1','b 2' | awk '{s+=$2} END {print "soma", s}'
free -h | Select-Object -First 2
lscpu | Select-Object -First 2
which notepad

"--- comandos do Windows intactos"
tree /A (Join-Path $PSScriptRoot '..\crates') | Select-Object -Skip 2 -First 2
timeout /t 0 /nobreak > $null; "timeout DOS rc=$LASTEXITCODE"
"ps alias -> " + (Get-Alias ps).Definition
"diff alias -> " + (Get-Alias diff).Definition
"kill alias -> " + (Get-Alias kill).Definition
(Get-Process -Id $PID).ProcessName
where.exe notepad
