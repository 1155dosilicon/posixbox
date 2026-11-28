# Verifies winbox uninstall/install keep HKCU\Environment\Path type and other entries intact.
$wb = 'D:\winbox\target\release\winbox.exe'
function Get-RawPath {
    $k = Get-Item 'HKCU:\Environment'
    [pscustomobject]@{ Kind = $k.GetValueKind('Path'); Raw = $k.GetValue('Path', $null, 'DoNotExpandEnvironmentNames') }
}
function Show-State($label, $ref) {
    $s = Get-RawPath
    $entries = $s.Raw -split ';' | Where-Object { $_ }
    $others = $entries | Where-Object { $_ -notmatch 'Programs\\winbox\\bin' }
    $refOthers = $ref -split ';' | Where-Object { $_ -and $_ -notmatch 'Programs\\winbox\\bin' }
    $same = (($others -join ';') -eq ($refOthers -join ';'))
    "{0,-18} tipo={1,-13} winbox={2} agy-literal={3} demais-entradas-iguais={4}" -f $label, $s.Kind, [bool]($entries -match 'Programs\\winbox\\bin'), [bool]($entries -contains '%LOCALAPPDATA%\agy\bin'), $same
}
$ref = (Get-RawPath).Raw
Show-State 'inicio' $ref
$env:Path = [Environment]::GetEnvironmentVariable('Path','Machine') + ';' + [Environment]::GetEnvironmentVariable('Path','User')
& $wb uninstall | Select-Object -First 2
Show-State 'apos uninstall' $ref
"pasta existe apos uninstall: " + (Test-Path "$env:LOCALAPPDATA\Programs\winbox\bin")
& $wb install | Select-Object -First 2
Show-State 'apos install' $ref
& $wb install | Out-Null
Show-State 'install repetido' $ref
$bin = "$env:LOCALAPPDATA\Programs\winbox\bin"
"hash instalado == build: " + ((Get-FileHash "$bin\sed.exe").Hash -eq (Get-FileHash $wb).Hash)
"entradas winbox no PATH: " + @((Get-RawPath).Raw -split ';' | Where-Object { $_ -match 'Programs\\winbox\\bin' }).Count
