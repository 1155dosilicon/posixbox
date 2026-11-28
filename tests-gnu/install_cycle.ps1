# Verifies posixbox uninstall/install keep HKCU\Environment\Path type and other entries intact.
# WARNING: this modifies the real installation (uninstalls, then reinstalls from target\release).
$wb = Join-Path $PSScriptRoot '..\target\release\posixbox.exe'
if (-not (Test-Path $wb)) { throw "build first: cargo build --release ($wb not found)" }

function Get-RawPath {
    $k = Get-Item 'HKCU:\Environment'
    [pscustomobject]@{ Kind = $k.GetValueKind('Path'); Raw = $k.GetValue('Path', $null, 'DoNotExpandEnvironmentNames') }
}
function Show-State($label, $ref) {
    $s = Get-RawPath
    $entries = $s.Raw -split ';' | Where-Object { $_ }
    $others = $entries | Where-Object { $_ -notmatch 'Programs\\posixbox\\bin' }
    $refOthers = $ref -split ';' | Where-Object { $_ -and $_ -notmatch 'Programs\\posixbox\\bin' }
    $same = (($others -join ';') -eq ($refOthers -join ';'))
    # Entries with variables (e.g. %LOCALAPPDATA%\x) must survive unexpanded.
    $refVars = $refOthers | Where-Object { $_ -match '%' }
    $varsKept = -not ($refVars | Where-Object { $entries -notcontains $_ })
    "{0,-18} tipo={1,-13} posixbox={2} variaveis-literais={3} demais-entradas-iguais={4}" -f $label, $s.Kind, [bool]($entries -match 'Programs\\posixbox\\bin'), $varsKept, $same
}

$ref = (Get-RawPath).Raw
Show-State 'inicio' $ref
$env:Path = [Environment]::GetEnvironmentVariable('Path','Machine') + ';' + [Environment]::GetEnvironmentVariable('Path','User')
& $wb uninstall | Select-Object -First 2
Show-State 'apos uninstall' $ref
"pasta removida apos uninstall: " + (-not (Test-Path "$env:LOCALAPPDATA\Programs\posixbox"))
& $wb install | Select-Object -First 2
Show-State 'apos install' $ref
& $wb install | Out-Null
Show-State 'install repetido' $ref
$bin = "$env:LOCALAPPDATA\Programs\posixbox\bin"
"hash instalado == build: " + ((Get-FileHash "$bin\sed.exe").Hash -eq (Get-FileHash $wb).Hash)
"entradas posixbox no PATH: " + @((Get-RawPath).Raw -split ';' | Where-Object { $_ -match 'Programs\\posixbox\\bin' }).Count
