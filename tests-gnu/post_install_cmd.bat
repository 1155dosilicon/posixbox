@echo off
echo --- cmd.exe
where sed uname
echo hello world| sed "s/world/posixbox/"
(echo a 1)> "%TEMP%\wb_cmd_test.txt"
(echo b 2)>> "%TEMP%\wb_cmd_test.txt"
awk "{s+=$2} END {print \"soma\", s}" "%TEMP%\wb_cmd_test.txt"
uname -sm
time /t >nul && echo time-builtin-ok
tree /A "%~dp0..\crates" | findstr /C:"posixbox-cli"
diff "%TEMP%\wb_cmd_test.txt" "%TEMP%\wb_cmd_test.txt" && echo diff-identical-ok
ps -o pid,comm | findstr /C:"PID"
del "%TEMP%\wb_cmd_test.txt"
