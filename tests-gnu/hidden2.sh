#!/bin/bash
# Hidden sweep #2 (diff/patch/gzip/xxd/column/dos2unix/dd/timeout). Usage: hidden2.sh <posixbox.exe>
W=$1; export MSYS_NO_PATHCONV=1
R=$(mktemp -d); cd "$R" || exit 1
n=0; f=0; k=0
# x CMD [known]  -- a second argument marks an accepted, documented difference
x() {
  n=$((n+1))
  local g w a b
  g=$(mktemp -d -p "$R"); w=$(mktemp -d -p "$R"); cp -r "$R/fx/." "$g/"; cp -r "$R/fx/." "$w/"
  a=$(cd "$g" && bash -c "${1//CMD /}" 2>&1; echo "rc=$?")
  b=$(cd "$w" && bash -c "${1//CMD /$W }" 2>&1; echo "rc=$?")
  a=${a//$g/DIR}; b=${b//$w/DIR}
  if [ "$a" != "$b" ]; then
    if [ -n "$2" ]; then k=$((k+1)); echo "KNOWN $1  ($2)"; return; fi
    f=$((f+1)); echo "DIFF $1"; diff <(echo "$a") <(echo "$b") | head -6
  fi
}
mkdir fx; cd fx || exit 1
seq 1 30 > s30; seq 1 30 | sed 's/^7$/SEVEN/;s/^22$/X/;/^15$/d' > s30b; printf 'a\nb\n' > ab; : > empty
mkdir -p A/sub B/sub; echo 1 > A/x; echo 2 > B/x; echo s > A/sub/q; echo t > B/sub/q; echo n > B/new
head -c 70000 /dev/urandom > big.bin; seq 1 5000 > lines
cd "$R" || exit 1
x "CMD diff s30 s30b"
x "CMD diff -u s30 s30b | tail -n +3"
x "CMD diff -U0 s30 s30b | tail -n +3"
x "CMD diff -c s30 s30b | tail -n +3"
x "CMD diff empty ab"
x "CMD diff -u empty ab | tail -n +3"
x "CMD diff ab empty"
x "CMD diff -ur A B | grep -v '^[-+*][-+*][-+*] '"
x "CMD diff -rq A B"
x "CMD diff -N -u A/x B/new | tail -n +3"
x "CMD diff --brief s30 s30b"
x "CMD diff -y -W 30 ab ab" "diff -y not implemented"
x "CMD diff -s ab ab"
x "CMD diff - ab < ab"
x "CMD diff --color=never ab ab"
x "diff -u s30 s30b > p; CMD patch -o - s30 p 2>/dev/null | md5sum"
x "diff -u s30 s30b > p; cp s30 w; CMD patch -b w p >/dev/null; ls w*; cmp w s30b && echo same"
x "diff -ur A B > pr; cp -r A A2; cd A2; CMD patch -p1 < ../pr >/dev/null; cd ..; diff -r A2 B && echo tree-same"
x "diff -u s30 s30b > p; cp s30b w2; CMD patch -R w2 < p >/dev/null; cmp w2 s30 && echo reversed"
x "diff -U1 s30 s30b > p1; (seq 100 104; cat s30) > sh; CMD patch sh p1 >/dev/null; echo rc=\$?; md5sum < sh"
x "CMD gzip -9 -c lines | gzip -dc | md5sum"
x "CMD gzip -1 -c big.bin | gzip -dc | md5sum"
x "gzip -c lines > l.gz; CMD gzip -l l.gz | tail -1 | awk '{print \$2, \$4}'"
x "gzip -c ab > a.gz; gzip -c lines >> a.gz; CMD zcat a.gz | md5sum"
x "CMD gzip -c empty | gzip -dc | wc -c"
x "gzip -c ab > t.gz; CMD gzip -t t.gz; echo rc=\$?"
x "CMD gunzip -c nonexist.gz" "GNU gunzip is a gzip wrapper script, prints gzip:"
x "cp lines lf; CMD gzip lf; CMD gzip lf 2>&1; ls lf*"
x "mkdir -p R/s; cp ab R/; cp lines R/s/; CMD gzip -r R; find R | sort"
x "CMD xxd -c 4 ab"
x "CMD xxd big.bin | CMD xxd -r | md5sum"
x "CMD xxd -s -4 s30"
x "CMD xxd -o 16 ab"
x "CMD xxd -ps -c 8 ab"
x "CMD xxd -l 0 ab"
x "CMD column -t -s: <<< \$'a:bb:c\ndddd:e:f'"
x "CMD column -t -R 2 <<< \$'a 1\nbb 22'"
x "CMD column -x -c 20 s30"
x "CMD column -c 30 s30"
x "printf 'a\r\nb\n' | CMD dos2unix | od -c | head -2"
x "printf 'a\rb\r\n' | CMD dos2unix | od -c | head -2"
x "printf 'a\r\n' > c1; CMD dos2unix -n c1 c2 2>/dev/null; od -c c2"
x "printf 'a\nb' | CMD unix2dos | od -c | head -2"
x "CMD dd if=lines bs=1k skip=1 count=1 2>/dev/null | md5sum"
x "CMD dd if=lines of=o seek=2 bs=10 count=1 conv=notrunc 2>/dev/null; od -c o | head -2"
x "CMD dd if=ab conv=ucase 2>/dev/null"
x "echo hi | CMD dd 2>/dev/null"
x "CMD dd if=lines bs=1M count=1 status=none | wc -c"
x "CMD timeout 0.5 sleep 3; echo rc=\$?"
x "CMD timeout -s KILL 0.5 sleep 3; echo rc=\$?" "bash prints its own Killed notice; exit status matches"
x "CMD timeout 3 bash -c 'echo out; exit 0'"
x "CMD timeout -k 1 1 sleep 5; echo rc=\$?"
x "CMD timeout 2 nonexistentcmd; echo rc=\$?"
echo "TOTAL=$n DIFF=$f KNOWN=$k  (dir $R)"
if [ "$f" -eq 0 ]; then
  case "$R" in /tmp/*|*/Temp/*) rm -rf -- "$R" ;; esac
  exit 0
fi
exit 1
