#!/bin/bash
# Differential tests: posixbox vs GNU (Git Bash). Usage: difftest.sh <posixbox.exe>
W=$1; export MSYS_NO_PATHCONV=1 MSYS2_ARG_CONV_EXCL='*'
D=$(mktemp -d); mkdir -p "$D/fx"; cd "$D/fx" || exit 1
printf 'alpha 1 x\nbeta 2 y\ngamma 3 z\ndelta 4 w\nalpha 5 v\n' > a.txt
printf 'line1\nline2\nline3\n' > b1.txt; printf 'line1\nLINE2\nline3\nline4\n' > b2.txt
printf 'name,age,city\nann,30,rio\nbob,4,sao paulo\n' > c.csv
printf 'x\r\ny\r\n' > crlf.txt; printf 'x\ny\n' > lf.txt
head -c 3000 /dev/urandom > rnd.bin
echo '{print $1}' > p.awk
mkdir -p d1/s d2/s; printf 'a\nb\n' > d1/f; printf 'a\nc\n' > d2/f; echo same > d1/s/g; echo same > d2/s/g; echo only > d1/o
printf '1\n2\n3\n4\n5\n6\n7\n8\n' > n1; printf '1\n2\nX\n4\n5\n6\n7\nY\n' > n2; printf 'a\n' > e1; printf 'a' > e2; printf 'x\n' > f1
printf 'k1 v1\nk2 v2\nk1 v3\n' > kv; printf 'x\ny\nz\n' > l3; printf 'a\nb\n' > ab; printf 'MZ\x90\x00' > mz.bin
printf 'a\nB\nc\nd\ne\n' > sr; printf 'a\nb\nc\nd\n' > sl; printf 'x\ty\nlonglonglonglonglonglonglonglong line here\n' > st1; printf 'x\ty\nshort\n' > st2
pass=0; fail=0
# t NAME 'command using CMD as the tool prefix'
t() {
  local name=$1 tpl=$2
  local g=${tpl//CMD /} w=${tpl//CMD /$W }
  local eg ew
  # each side runs in its own fresh copy of the fixtures
  rm -rf "$D/_g" "$D/_w"; cp -rp "$D/fx" "$D/_g"; cp -rp "$D/fx" "$D/_w"
  eg=$(cd "$D/_g" && bash -c "$g" 2>/dev/null; echo "rc=$?"); ew=$(cd "$D/_w" && bash -c "$w" 2>/dev/null; echo "rc=$?")
  if [ "$eg" == "$ew" ]; then pass=$((pass+1)); return; fi
  if [ "$(printf %s "$eg" | tr -d '\r')" == "$(printf %s "$ew" | tr -d '\r')" ]; then echo "CRLF-ONLY  $name"; return; fi
  fail=$((fail+1)); echo "FAIL  $name"; echo "   cmd: $g"
  diff <(echo "$eg") <(echo "$ew") | head -8 | sed 's/^/   /'
}
# ---- sed
t sed-s        "CMD sed 's/a/A/g' a.txt"
t sed-n-p      "CMD sed -n '2,3p' a.txt"
t sed-regex-d  "CMD sed '/alpha/d' a.txt"
t sed-E-group  "CMD sed -E 's/([a-z]+) ([0-9])/\\2-\\1/' a.txt"
t sed-last     "CMD sed -n '\$p' a.txt"
t sed-y        "CMD sed 'y/abc/xyz/' a.txt"
t sed-a        "CMD sed '2a ADDED' a.txt"
t sed-i-cmd    "CMD sed '3i INS' a.txt"
t sed-c        "CMD sed '4c CHG' a.txt"
t sed-q        "CMD sed 3q a.txt"
t sed-range-re "CMD sed -n '/beta/,/delta/p' a.txt"
t sed-amp      "CMD sed 's/[0-9]/<&>/' a.txt"
t sed-I        "CMD sed 's/ALPHA/Z/I' a.txt"
t sed-Nth      "CMD sed 's/a/_/2' a.txt"
t sed-stdin    "printf 'foo\nbar\n' | CMD sed 's/o/0/g'"
t sed-multi-e  "CMD sed -e 's/a/1/' -e 's/b/2/' a.txt"
t sed-semi     "CMD sed 's/a/1/;s/e/3/' a.txt"
t sed-step     "CMD sed -n '1~2p' a.txt"
t sed-neg      "CMD sed '2!d' a.txt"
t sed-braces   "CMD sed -n '/a/{s/a/@/;p}' a.txt"
t sed-hold     "CMD sed -n 'h;n;G;p' a.txt"
t sed-eq       "CMD sed -n '/gamma/=' a.txt"
t sed-delim    "CMD sed 's|a|/|g' a.txt"
t sed-inplace  "cp a.txt i.txt && CMD sed -i 's/beta/BETA/' i.txt && cat i.txt"
t sed-i-bak    "cp a.txt j.txt && CMD sed -i.bak 's/beta/B/' j.txt && cat j.txt j.txt.bak"
t sed-crlf-in  "CMD sed 's/x/X/' crlf.txt | od -c"
t sed-bad      "CMD sed 's/a/b' a.txt"
# ---- awk
t awk-print    "CMD awk '{print \$2, \$1}' a.txt"
t awk-sum      "CMD awk '{s+=\$2} END {print s, NR}' a.txt"
t awk-F        "CMD awk -F, 'NR>1 {print \$3}' c.csv"
t awk-v        "CMD awk -v k=3 '\$2>k' a.txt"
t awk-arr      "CMD awk '{c[\$1]++} END {for (k in c) print k, c[k]}' a.txt | sort"
t awk-printf   "CMD awk '{printf \"%-6s|%03d|%.2f\\n\", \$1, \$2, \$2/3}' a.txt"
t awk-NF       "CMD awk '{print NF, \$NF}' a.txt"
t awk-OFS      "CMD awk 'BEGIN{OFS=\"-\"} {\$1=\$1; print}' a.txt"
t awk-gsub     "CMD awk '{gsub(/a/,\"4\"); print}' a.txt"
t awk-substr   "CMD awk '{print substr(\$1,2,3), length(\$1), toupper(\$3)}' a.txt"
t awk-split    "CMD awk 'BEGIN{n=split(\"a:b:c\",x,\":\"); print n, x[3]}'"
t awk-regex    "CMD awk '/^[ab]/ {print \$1}' a.txt"
t awk-if       "CMD awk '{if (\$2%2==0) print \"even\", \$2; else print \"odd\", \$2}' a.txt"
t awk-while    "CMD awk 'BEGIN{i=0; while(i<3){printf \"%d \", i; i++}; print \"\"}'"
t awk-sprintf  "CMD awk 'BEGIN{s=sprintf(\"%5.1f%%\", 12.345); print s}'"
t awk-match    "CMD awk '\$1 ~ /ta\$/ {print}' a.txt"
t awk-concat   "CMD awk '{x = x \$1 \",\"} END {print x}' a.txt"
t awk-num      "CMD awk 'BEGIN{print 1/3, 2^10, 10%3, int(-3.7), 1e6, 0.1+0.2, 100000000}'"
t awk-stdin    "printf '3\n1\n2\n' | CMD awk '{print \$1*2}'"
t awk-FNR      "CMD awk '{print FILENAME, FNR, NR}' b1.txt b2.txt"
t awk-sub      "CMD awk '{sub(/[0-9]+/, \"N\"); print}' a.txt"
t awk-index    "CMD awk 'BEGIN{print index(\"hello\",\"ll\")}'"
t awk-next     "CMD awk '/beta/{next} {print \$1}' a.txt"
t awk-ternary  "CMD awk '{print (\$2>2 ? \"big\" : \"small\")}' a.txt"
t awk-uninit   "CMD awk 'BEGIN{print x+0, \"[\" x \"]\"}'"
t awk-delete   "CMD awk 'BEGIN{a[1];a[2];delete a[1]; for(k in a) print k; print (1 in a), (2 in a)}'"
t awk-range    "CMD awk '/beta/,/delta/' a.txt"
t awk-file-f   "CMD awk -f p.awk a.txt"
t awk-cmp-str  "CMD awk 'BEGIN{print (\"10\"<\"9\"), (10<9)}'"
t awk-cmp-fld  "printf '10\n9\n' | CMD awk '\$1>5'"
t awk-getline  "printf 'a\nb\nc\n' | CMD awk 'NR==1{getline; print \"got\", \$0}'"
t awk-for      "CMD awk 'BEGIN{for(i=1;i<=3;i++) s=s i; print s}'"
t awk-exit     "CMD awk 'NR==2{exit 7} {print}' a.txt"
t awk-func     "CMD awk 'function sq(x){return x*x} BEGIN{print sq(7)}'"
t awk-pattern-only "CMD awk 'NR%2' a.txt"
t awk-dollar0  "CMD awk '{\$2=\"X\"; print; print NF}' a.txt"
t awk-printf-s "CMD awk 'BEGIN{printf \"%s %d %x %o %e %c\\n\", \"a\", 42, 255, 8, 1234.5, 65}'"
t awk-FS-re    "printf 'a1b22c\n' | CMD awk -F'[0-9]+' '{print \$2, NF}'"
# ---- diff / patch
t diff-norm    "CMD diff b1.txt b2.txt"
t diff-u       "CMD diff -u b1.txt b2.txt | tail -n +3"
t diff-q       "CMD diff -q b1.txt b2.txt"
t diff-same    "CMD diff b1.txt b1.txt"
t diff-i       "CMD diff -i b1.txt b2.txt"
t diff-missing "CMD diff b1.txt nope.txt"
t diff-a-ins   "CMD diff a.txt b1.txt"
t patch-apply  "diff -u b1.txt b2.txt > p.diff; cp b1.txt pp.txt; CMD patch pp.txt p.diff >/dev/null; cat pp.txt"
t patch-R      "diff -u b1.txt b2.txt > p2.diff; cp b2.txt pr.txt; CMD patch -R pr.txt p2.diff >/dev/null; cat pr.txt"
t patch-p1     "mkdir -p o n; cp b1.txt o/f.txt; cp b2.txt n/f.txt; diff -u o/f.txt n/f.txt | sed 's#o/f.txt#a/f.txt#;s#n/f.txt#b/f.txt#' > p3.diff; cp b1.txt f.txt; CMD patch -p1 < p3.diff >/dev/null; cat f.txt"
# ---- column / rev / dos2unix / xxd
t column-t     "CMD column -t -s, c.csv"
t column-t-ws  "CMD column -t a.txt"
t dos2unix     "CMD dos2unix < crlf.txt | od -c"
t unix2dos     "CMD unix2dos < lf.txt | od -c"
t dos2unix-f   "cp crlf.txt d2.txt; CMD dos2unix -q d2.txt; od -c d2.txt"
t xxd          "CMD xxd a.txt"
t xxd-p        "CMD xxd -p rnd.bin"
t xxd-c-g      "CMD xxd -c 8 -g 2 a.txt"
t xxd-l-s      "CMD xxd -s 4 -l 20 a.txt"
t xxd-u        "CMD xxd -u -l 32 rnd.bin"
t xxd-r        "xxd rnd.bin | CMD xxd -r | md5sum"
t xxd-rp       "xxd -p rnd.bin | CMD xxd -r -p | md5sum"
t xxd-stdin    "printf 'hi' | CMD xxd"
# ---- gzip
t gzip-rt      "CMD gzip -c a.txt | gzip -dc"
t gunzip-gnu   "gzip -c a.txt > g1.gz; CMD gunzip -c g1.gz"
t zcat         "gzip -c a.txt > g2.gz; CMD zcat g2.gz"
t gzip-file    "cp a.txt gz3.txt; CMD gzip gz3.txt; ls gz3.txt* ; gzip -dc gz3.txt.gz"
t gzip-k       "cp a.txt gz4.txt; CMD gzip -k gz4.txt; ls gz4.txt*"
t gunzip-file  "gzip -c a.txt > gz5.txt.gz; CMD gunzip gz5.txt.gz; ls gz5*; cat gz5.txt"
t gzip-t-bad   "echo garbage > bad.gz; CMD gzip -t bad.gz"
t gzip-stdin   "cat rnd.bin | CMD gzip | gzip -dc | md5sum"
t gzip-d-stdin "gzip -c rnd.bin | CMD gzip -d | md5sum"
# ---- dd / timeout
t dd-count     "CMD dd if=rnd.bin of=dd.out bs=100 count=3 2>/dev/null; wc -c < dd.out"
t dd-skip      "CMD dd if=a.txt bs=1 skip=6 count=5 2>/dev/null"
t dd-stdout    "CMD dd if=a.txt bs=4 count=2 2>/dev/null"
t timeout-ok   "CMD timeout 5 bash -c 'exit 3'"
t timeout-kill "CMD timeout 1 ping -n 5 127.0.0.1 >/dev/null"
# ---- round 2
t awk-outpipe  "printf 'b 2\na 1\n' | CMD awk '{print \$2 | \"sort\"}'"
t awk-outpipe-close "CMD awk 'BEGIN{print \"z\" | \"sort\"; print \"a\" | \"sort\"; close(\"sort\"); print \"after\"}'"
t awk-system   "CMD awk 'BEGIN{r=system(\"exit 3\"); print r}'"
t awk-environ  "FOO=bar CMD awk 'BEGIN{print ENVIRON[\"FOO\"]}'"
t awk-RS-para  "printf 'p1a\np1b\n\np2a\n' | CMD awk 'BEGIN{RS=\"\"} {print NR\": \"\$1}'"
t awk-RS-char  "printf 'a;b;c' | CMD awk 'BEGIN{RS=\";\"} {print}'"
t awk-NF-set   "printf 'a b c\n' | CMD awk '{NF=2; print}'"
t awk-dowhile  "CMD awk 'BEGIN{do{i++}while(i<5); print i}'"
t awk-pow2     "CMD awk 'BEGIN{print 2**3, 7%-3, -7%3; x=2; x**=3; print x}'"
t awk-err-rc   "CMD awk 'BEGIN{' ; echo rc=\$?"
t sed-plusN    "printf 'a\nb\nc\nd\n' | CMD sed -n '2,+1p'"
t sed-tildeN   "printf '1\n2\n3\n4\n5\n6\n' | CMD sed -n '2,~4p'"
t sed-r        "printf 'a\nb\n' | CMD sed '1r f1'"
t sed-w        "printf 'a\nb\n' | CMD sed -n '1w o2'; cat o2"
t sed-s-w      "printf 'a\nb\n' | CMD sed -n 's/b/B/w o3'; cat o3"
t sed-l        "printf 'l1\tx\nl2\n' | CMD sed -n 'l'"
t sed-s-opt    "CMD sed -s -n '\$p' b1.txt b2.txt"
t sed-z        "printf 'a\0b\0' | CMD sed -z 's/^/>/' | od -c"
t diff-r       "CMD diff -r d1 d2"
t diff-qr      "CMD diff -qr d1 d2"
t diff-c       "CMD diff -c n1 n2 | tail -n +3"
t diff-C1      "CMD diff -C1 n1 n2 | tail -n +3"
t diff-noeol   "CMD diff e1 e2"
t diff-u-noeol "CMD diff -u e1 e2 | tail -n +3"
t patch-dry    "diff -u n1 n2 > p; cp n1 t1; CMD patch --dry-run t1 p; cmp t1 n1 && echo unchanged"
t patch-noeol  "diff -u e1 e2 > pe; cp e1 te; CMD patch te pe >/dev/null; od -c te"
t column-c     "printf 'a\nb\nc\nd\n' | CMD column -c 10"
t xxd-i        "printf 'abcdefghijklmnopqrstuvwxyz' | CMD xxd -i"
t xxd-i-file   "printf 'abc' > xi.bin; CMD xxd -i xi.bin"
t xxd-b        "printf 'abc' | CMD xxd -b"
t xxd-e        "printf 'abcdefgh' | CMD xxd -e"
t dos2unix-bom "printf '\xef\xbb\xbfa\r\n' | CMD dos2unix | od -c"
# ---- round 3
t awk-printf-paren "CMD awk 'BEGIN{printf(\"%d%%\n\", 50); printf(\"%s-%s\n\", \"a\", \"b\")}'"
t awk-print-paren  "CMD awk 'BEGIN{print(\"a\", \"b\"); print(1)(2)}'"
t awk-devstderr    "CMD awk '{print > \"/dev/stderr\"}' l3 2>&1"
t awk-devstdout    "CMD awk '{print > \"/dev/stdout\"; printf \"%s\n\", \"p\" > \"/dev/stderr\"}' l3 2>&1"
t awk-split-empty  "CMD awk 'BEGIN{n=split(\"abc\", c, \"\"); print n, c[1], c[3]}'"
t awk-unary-plus   "CMD awk 'BEGIN{x=\"3x\"; print x+0, +\"1e3\", -\"2\", \"0x1A\"+0, \".5\"+0}'"
t awk-printf-noarg "CMD awk 'BEGIN{printf \"%s|%d\n\"}' 2>/dev/null"
t sed-zero-addr    "CMD sed '0,/k1/s//K1/' kv"
t sed-empty-re     "CMD sed -n '/k2/{s//K2/;p}' kv"
t sed-case-U       "CMD sed -E 's/(k)([0-9])/\U\1\E\2/' kv"
t sed-case-u       "CMD sed 's/.*/\u&/' l3"
t sed-case-L       "printf 'ABC def\n' | CMD sed -E 's/(\w+) (\w+)/\L\1 \U\2/'"
t sed-long-opts    "CMD sed --expression='s/x/1/' --quiet --expression=p l3"
t sed-long-opts2   "CMD sed --regexp-extended --silent 's/(y)/<\1>/p' l3"
t sed-y-escape     "CMD sed 'N;y/\n/,/' ab"
t sed-nofile-rc    "CMD sed p nofile.txt ab"
t file-mz          "CMD file mz.bin"
# ---- round 5: diff -y (side by side)
t diff-y           "CMD diff -y sl sr"
t diff-y-W40       "CMD diff -y -W 40 sl sr"
t diff-yW50        "CMD diff -yW 50 sl sr"
t diff-y-suppress  "CMD diff -y --suppress-common-lines sl sr"
t diff-y-leftcol   "CMD diff -y --left-column sl sr"
t diff-y-tabs      "CMD diff -y -W 30 st1 st2"
t diff-y-expand    "CMD diff -y -t -W 30 st1 st2"
t diff-y-noeol     "CMD diff -y e1 e2; CMD diff -y e2 e1"
t diff-y-devnull   "CMD diff -y sl /dev/null; CMD diff -y /dev/null sr"
t diff-y-same      "CMD diff -y sl sl"
t diff-y-icase     "CMD diff -y -i sl sr"
echo "PASS=$pass FAIL=$fail  (dir $D)"

# Exit non-zero on failures (for CI); keep the temp dir only when something failed.
if [ "$fail" -eq 0 ]; then
  case "$D" in /tmp/*|*/Temp/*) rm -rf -- "$D" ;; esac
  exit 0
fi
exit 1
