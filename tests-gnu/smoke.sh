#!/bin/bash
# Smoke tests for posixbox commands without a GNU reference. Usage: smoke.sh <posixbox.exe>
W=$1; export MSYS_NO_PATHCONV=1 MSYS2_ARG_CONV_EXCL='*'
D=$(mktemp -d); cd "$D" || exit 1
mkdir -p tr/sub/deep tr/.hid; echo hi > tr/a.txt; echo yo > tr/sub/b.log; echo z > tr/sub/deep/c.txt; echo h > tr/.hid/h.txt
printf 'MZ\x90\x00' > pe.bin; printf '\x89PNG\r\n\x1a\n0000' > img.png; printf '%%PDF-1.4\n' > doc.pdf; printf '#!/bin/sh\necho\n' > s.sh
printf 'hello\x00\x01\x02world_long_string\x00ab\x00' > str.bin
pass=0; fail=0
# c NAME EXPECT_RC GREP_REGEX(on stdout+stderr, '' = no check) -- command...
c() {
  local name=$1 erc=$2 re=$3; shift 3
  local out rc
  out=$(timeout 20 "$@" 2>&1); rc=$?
  if [ "$rc" == "124" ]; then fail=$((fail+1)); echo "HANG  $name ($*)"; return; fi
  if [ "$erc" != "*" ] && [ "$rc" != "$erc" ]; then fail=$((fail+1)); echo "FAIL  $name rc=$rc expected $erc ($*)"; echo "$out" | head -5 | sed 's/^/   /'; return; fi
  if [ -n "$re" ] && ! echo "$out" | grep -qE -- "$re"; then fail=$((fail+1)); echo "FAIL  $name output !~ /$re/ ($*)"; echo "$out" | head -5 | sed 's/^/   /'; return; fi
  pass=$((pass+1))
}
c rev        0 '^cba$'          bash -c "printf 'abc\n' | $W rev"
c rev-utf8   0 '^ãçé$'          bash -c "printf 'éçã\n' | $W rev"
c strings    0 'world_long_string' $W strings str.bin
c strings-n  0 '^hello$'        $W strings -n 5 str.bin
c hexdump-C  0 '^00000000  68 65 6c 6c 6f 00 01 02' $W hexdump -C str.bin
c uname-a    0 'Windows|MINGW|NT' $W uname -a
c uname-s    0 '.'              $W uname -s
c uname-m    0 'x86_64'         $W uname -m
c id         0 'uid='           $W id
c id-un      0 "$(whoami | sed 's/.*\\//')" $W id -un
c groups     0 '.'              $W groups
c free       0 'Mem:'           $W free -h
c free-m     0 'Mem:'           $W free -m
c lscpu      0 'Architecture|CPU' $W lscpu
c lscpu-J    0 '^\{|"lscpu"'    $W lscpu -J
c lsblk      0 'NAME|disk'      $W lsblk
c lsblk-J    0 '\{'             $W lsblk -J
c ps         0 'PID'            $W ps
c ps-aux     0 'PID'            $W ps aux
c ps-ef      0 'PID'            $W ps -ef
c pgrep      0 '^[0-9]+'        $W pgrep -i explorer
c pgrep-none 1 ''               $W pgrep zzznoprocesszzz
c pgrep-l    0 'explorer'       $W pgrep -l -i explorer
c kill-l     0 'TERM|KILL'      $W kill -l
c kill-bad   '*' ''             $W kill 999999
c kill-pid0  '*' ''             $W kill -9 4
c lsof-i     0 ''               $W lsof -i
c tree       0 'sub'            $W tree tr
c tree-L1    0 ''               $W tree -L 1 tr
c tree-a     0 'hid'            $W tree -a tr
c tree-d     0 'deep'           $W tree -d tr
c tree-dos   0 '.'              $W tree /A tr
c tree-dosF  0 'a.txt'          $W tree /F /A tr
c which      0 'cmd.exe'        $W which cmd
c which-a    0 'cmd'            $W which -a cmd
c which-miss 1 ''               $W which zzznotacmd
c file-pe    0 'PE|MS-DOS|executable' $W file pe.bin
c file-png   0 'PNG'            $W file img.png
c file-pdf   0 'PDF'            $W file doc.pdf
c file-sh    0 'script|text'    $W file s.sh
c file-txt   0 'text'           $W file tr/a.txt
c file-real  0 'PE32\+|executable' $W file "$(cygpath -m "$W")"
c file-dir   0 'directory'      $W file tr
c sync       0 ''               $W sync
c shred      0 ''               bash -c "echo secret > sh.txt; $W shred -u sh.txt; [ ! -e sh.txt ]"
c shred-dir  '*' ''             $W shred tr
c chmod-600  0 ''               bash -c "echo k > key; $W chmod 600 key"
c chmod-x    0 ''               bash -c "echo k > key2; $W chmod +x key2"
c chmod-w    0 ''               bash -c "echo k > ro; $W chmod -w ro; ! (echo x >> ro) 2>/dev/null"
c chmod-back 0 ''               bash -c "$W chmod u+w ro && echo x >> ro"
c time       0 'real'           $W time cmd /c exit 0
c time-rc    5 ''               $W time cmd /c exit 5
c ss         0 ''               $W ss -tan
c ss-l       0 ''               $W ss -tln
c ip-a       0 'inet|lo|Loopback' $W ip addr
c ip-r       0 '.'              $W ip route
c ip-br      0 '.'              $W ip -br addr
c rsync-a    0 ''               bash -c "$W rsync -a tr/ dst/ && diff -r tr dst"
c rsync-del  0 ''               bash -c "$W rsync -a tr/ dst2/ && touch dst2/extra && $W rsync -a --delete tr/ dst2/ && [ ! -e dst2/extra ]"
c rsync-n    0 ''               bash -c "$W rsync -an tr/ dst3/ && [ ! -e dst3/a.txt ]"
c rsync-excl 0 ''               bash -c "$W rsync -a --exclude '*.log' tr/ dst4/ && [ ! -e dst4/sub/b.log ] && [ -e dst4/a.txt ]"
c timeout-dos '*' 'redirecionamento|redirect' $W timeout /t 0 /nobreak
c dd-raw     '*' 'raw|refus|allow' $W dd if=/dev/zero of='\\.\PhysicalDrive0' bs=512 count=1
c dd-zero    0 ''               bash -c "$W dd if=/dev/zero of=z.bin bs=1k count=4 2>/dev/null && [ \$(wc -c < z.bin) = 4096 ]"
c nc-z       '*' ''             $W nc -z -w 2 127.0.0.1 1
c nc-loop    0 'ping-over-nc'   bash -c "($W nc -l -p 47123 > ncout.txt &) ; sleep 1; echo ping-over-nc | $W nc -w 2 127.0.0.1 47123; sleep 1; cat ncout.txt"
c less-pipe  0 'line3'          bash -c "printf 'line1\nline2\nline3\n' | $W less"
c less-F     0 'line2'          bash -c "printf 'line1\nline2\n' | $W less -F"
c more-pipe  0 'm2'             bash -c "printf 'm1\nm2\n' | $W more"
c watch-help 0 'watch|Usage|usage' $W watch --help
c doctor     0 '.'              $W doctor
c init-ps    0 'function|Set-Alias|ps' $W init powershell
c init-cmd   '*' '.'            $W init cmd
c list       0 'Total'          $W list
c help       0 '.'              $W --help
c version    0 '0\.'            $W --version
c unknown    2 'unrecognized|unknown' $W zzzbogus
# multi-call via hard link
mkdir -p hl; ln "$W" hl/uname.exe 2>/dev/null || cp "$W" hl/uname.exe; ln "$W" hl/sed.exe 2>/dev/null || cp "$W" hl/sed.exe
c argv0-uname 0 'x86_64|Windows' ./hl/uname.exe -a
c argv0-sed  0 '^b$'            bash -c "echo a | ./hl/sed.exe s/a/b/"
echo "PASS=$pass FAIL=$fail  (dir $D)"

# Exit non-zero on failures (for CI); keep the temp dir only when something failed.
if [ "$fail" -eq 0 ]; then
  case "$D" in /tmp/*|*/Temp/*) rm -rf -- "$D" ;; esac
  exit 0
fi
exit 1
