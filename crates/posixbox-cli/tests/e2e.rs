//! End-to-end integration tests for `posixbox` multi-call binary, manager,
//! DOS auto-fallbacks, and representative commands across all 4 domains.

use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

fn posixbox_bin() -> &'static str {
    env!("CARGO_BIN_EXE_posixbox")
}

fn run_with_stdin(args: &[&str], stdin_data: &[u8]) -> (i32, String, String) {
    let mut child = Command::new(posixbox_bin())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn posixbox");

    if let Some(mut sin) = child.stdin.take() {
        sin.write_all(stdin_data).expect("write stdin");
    }
    let out = child.wait_with_output().expect("wait posixbox");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn manager_list_doctor_install_multicall_and_uninstall() {
    let dir = tempfile::tempdir().unwrap();
    let dir_str = dir.path().to_string_lossy().into_owned();

    // Install into isolated temp dir WITHOUT touching HKCU PATH
    let (code, stdout, stderr) =
        run_with_stdin(&["install", "--dir", &dir_str, "--no-path", "--force"], b"");
    assert_eq!(code, 0, "stderr: {stderr}");
    assert!(stdout.contains("Created 41 command shims"));

    // Verify hard-link multi-call dispatch works via `uname.exe`, `sed.exe`, `less.exe`, `more.exe`
    let uname_exe = dir.path().join("uname.exe");
    let out = Command::new(&uname_exe).arg("-s").output().unwrap();
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "Windows_NT");

    let sed_exe = dir.path().join("sed.exe");
    let mut child = Command::new(&sed_exe)
        .arg("s/linux/posixbox/g")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"hello linux\n")
        .unwrap();
    let res = child.wait_with_output().unwrap();
    assert!(res.status.success());
    assert_eq!(String::from_utf8_lossy(&res.stdout), "hello posixbox\n");

    // Piped `less` and `more` pass content cleanly through non-TTY stdout
    let less_exe = dir.path().join("less.exe");
    let mut lchild = Command::new(&less_exe)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    lchild
        .stdin
        .take()
        .unwrap()
        .write_all(b"line1\nline2\n")
        .unwrap();
    let lres = lchild.wait_with_output().unwrap();
    assert!(lres.status.success());
    assert_eq!(String::from_utf8_lossy(&lres.stdout), "line1\nline2\n");

    let more_exe = dir.path().join("more.exe");
    let mut mchild = Command::new(&more_exe)
        .arg("-s")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    mchild
        .stdin
        .take()
        .unwrap()
        .write_all(b"a\n\n\nb\n")
        .unwrap();
    let mres = mchild.wait_with_output().unwrap();
    assert!(mres.status.success());
    assert_eq!(String::from_utf8_lossy(&mres.stdout), "a\n\nb\n");

    // Disable & re-enable a single shim
    let (dc, _, _) = run_with_stdin(&["disable", "rev", "--dir", &dir_str], b"");
    assert_eq!(dc, 0);
    assert!(!dir.path().join("rev.exe").exists());

    let (ec, _, _) = run_with_stdin(&["enable", "rev", "--dir", &dir_str, "--force"], b"");
    assert_eq!(ec, 0);
    assert!(dir.path().join("rev.exe").exists());

    // Doctor & init powershell
    let (doc_c, doc_out, _) = run_with_stdin(&["doctor", "--dir", &dir_str], b"");
    assert_eq!(doc_c, 0);
    assert!(doc_out.contains("posixbox doctor"));

    let (init_c, init_out, _) = run_with_stdin(&["init", "powershell", "--dir", &dir_str], b"");
    assert_eq!(init_c, 0);
    assert!(init_out.contains("function global:diff"));

    // Clean uninstall
    let (uc, _, _) = run_with_stdin(&["uninstall", "--dir", &dir_str, "--no-path"], b"");
    assert_eq!(uc, 0);
    assert!(!dir.path().join("sed.exe").exists());
    // The emptied install directory itself is removed too.
    assert!(!dir.path().exists(), "install dir left behind");
}

#[test]
fn uninstall_run_from_installed_copy_cleans_up() {
    // Default-style layout `<tmp>\posixbox\bin`, uninstalled by the installed exe itself
    // (the normal `posixbox uninstall` case), which cannot delete its own running image.
    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("posixbox").join("bin");
    let bin_str = bin.to_string_lossy().into_owned();
    let (code, _, err) =
        run_with_stdin(&["install", "--dir", &bin_str, "--no-path", "--force"], b"");
    assert_eq!(code, 0, "stderr: {err}");

    let out = Command::new(bin.join("posixbox.exe"))
        .args(["uninstall", "--dir", &bin_str, "--no-path"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !root.path().join("posixbox").exists(),
        "leftovers after self-uninstall; stderr: {stderr}"
    );
    // The running image was parked in %TEMP%; remove it now that it has exited.
    if let Some(parked) = stderr
        .split("moved it to ")
        .nth(1)
        .and_then(|s| s.split(" (safe").next())
    {
        let _ = fs::remove_file(parked.trim());
    }
}

#[test]
fn text_pipeline_applets_end_to_end() {
    let (c, out, _) = run_with_stdin(&["awk", "-F:", "{print $2 \"=\" $1}"], b"a:1\nb:2\n");
    assert_eq!(c, 0);
    assert_eq!(out, "1=a\n2=b\n");

    let (c, out, _) = run_with_stdin(&["rev"], b"posixbox\n12345\n");
    assert_eq!(c, 0);
    assert_eq!(out, "xobxisop\n54321\n");

    let (c, out, _) = run_with_stdin(&["column", "-t", "-s,"], b"name,val\nalpha,1\nb,200\n");
    assert_eq!(c, 0);
    assert_eq!(out, "name   val\nalpha  1\nb      200\n");

    let (c, out, _) = run_with_stdin(&["xxd", "-p"], b"Hi!");
    assert_eq!(c, 0);
    assert_eq!(out.trim(), "486921");

    let (c, out, _) = run_with_stdin(&["xxd", "-r", "-p"], b"486921\n");
    assert_eq!(c, 0);
    assert_eq!(out, "Hi!");

    let (c, out, _) = run_with_stdin(&["hexdump", "-C"], b"Hello");
    assert_eq!(c, 0);
    assert!(out.contains("48 65 6c 6c 6f"));
    assert!(out.contains("|Hello|"));
}

#[test]
fn proc_and_sys_applets_end_to_end() {
    let (c, out, _) = run_with_stdin(&["uname", "-a"], b"");
    assert_eq!(c, 0);
    assert!(out.contains("Windows_NT"));

    let (c, out, _) = run_with_stdin(&["free", "-h"], b"");
    assert_eq!(c, 0);
    assert!(out.contains("Mem:") && out.contains("Swap:"));

    let (c, out, _) = run_with_stdin(&["lscpu"], b"");
    assert_eq!(c, 0);
    assert!(out.contains("Architecture:") && out.contains("CPU(s):"));

    let (c, out, _) = run_with_stdin(&["ps", "-e"], b"");
    assert_eq!(c, 0);
    assert!(out.contains("PID"));

    let (c, out, _) = run_with_stdin(&["id"], b"");
    assert_eq!(c, 0);
    assert!(out.contains("uid="));

    let (c, out, _) = run_with_stdin(&["lsblk"], b"");
    assert_eq!(c, 0);
    assert!(out.contains("NAME"));

    let (c, out, _) = run_with_stdin(&["ss", "-tl"], b"");
    assert_eq!(c, 0);
    assert!(out.contains("Netid"));

    let (c, out, _) = run_with_stdin(&["ip", "-br", "addr"], b"");
    assert_eq!(c, 0);
    assert!(!out.trim().is_empty());
}

#[test]
fn timeout_job_enforcement_and_dos_fallbacks() {
    // 1. Linux timeout kills a sleeping process cleanly with exit code 124
    let (c, _, _) = run_with_stdin(
        &[
            "timeout",
            "300ms",
            "powershell",
            "-NoProfile",
            "-Command",
            "Start-Sleep -Seconds 5",
        ],
        b"",
    );
    assert_eq!(c, 124);

    // 2. Fast command completes with its own exit code
    let (c, out, _) = run_with_stdin(&["timeout", "5s", "cmd", "/C", "echo ok"], b"");
    assert_eq!(c, 0);
    assert_eq!(out.trim(), "ok");

    // 3. DOS fallback for `tree /A` delegates cleanly to System32\tree.com
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("sub")).unwrap();
    let dir_s = dir.path().to_string_lossy().into_owned();
    let (c, out, _) = run_with_stdin(&["tree", &dir_s, "/A"], b"");
    assert_eq!(c, 0);
    assert!(out.contains("sub"));

    // 4. Linux `tree -L 1 --ascii`
    let (c, out, _) = run_with_stdin(&["tree", "-L", "1", "--ascii", &dir_s], b"");
    assert_eq!(c, 0);
    assert!(out.contains("`-- sub"));

    // 5. `file` identifies posixbox.exe itself as PE32+ x86-64 executable!
    let (c, out, _) = run_with_stdin(&["file", posixbox_bin()], b"");
    assert_eq!(c, 0);
    assert!(out.contains("PE32+ executable (x86-64)"));

    // 6. `which cmd` resolves System32\cmd.exe
    let (c, out, _) = run_with_stdin(&["which", "cmd"], b"");
    assert_eq!(c, 0);
    assert!(out.to_ascii_lowercase().contains("cmd.exe"));

    // 7. `time -p` reports wall/user/sys on stderr
    let (c, _, err) = run_with_stdin(&["time", "-p", "cmd", "/C", "exit 0"], b"");
    assert_eq!(c, 0);
    assert!(err.contains("real ") && err.contains("user ") && err.contains("sys "));
}

#[test]
fn gzip_zcat_and_diff_patch_e2e() {
    let dir = tempfile::tempdir().unwrap();
    let f1 = dir.path().join("v1.txt");
    let f2 = dir.path().join("v2.txt");
    let patch_file = dir.path().join("change.patch");
    fs::write(&f1, "alpha\nbeta\ngamma\n").unwrap();
    fs::write(&f2, "alpha\nBETA\ngamma\ndelta\n").unwrap();

    let (c, diff_out, _) = run_with_stdin(
        &["diff", "-u", &f1.to_string_lossy(), &f2.to_string_lossy()],
        b"",
    );
    assert_eq!(c, 1);
    assert!(diff_out.contains("-beta") && diff_out.contains("+BETA"));
    fs::write(&patch_file, &diff_out).unwrap();

    // Apply patch to v1.txt so it matches v2.txt
    let (pc, _, perr) = run_with_stdin(
        &[
            "patch",
            &f1.to_string_lossy(),
            &patch_file.to_string_lossy(),
        ],
        b"",
    );
    assert_eq!(pc, 0, "patch stderr: {perr}");
    assert_eq!(
        fs::read_to_string(&f1).unwrap(),
        "alpha\nBETA\ngamma\ndelta\n"
    );

    // gzip -k & zcat
    let (gc, _, gerr) = run_with_stdin(&["gzip", "-k", &f2.to_string_lossy()], b"");
    assert_eq!(gc, 0, "gzip stderr: {gerr}");
    let gz = dir.path().join("v2.txt.gz");
    let (zc, zout, _) = run_with_stdin(&["zcat", &gz.to_string_lossy()], b"");
    assert_eq!(zc, 0);
    assert_eq!(zout, "alpha\nBETA\ngamma\ndelta\n");
}

#[test]
fn gnu_compatibility_regressions_all_12() {
    let dir = tempfile::tempdir().unwrap();
    let a_txt = dir.path().join("a.txt");
    let a_content = "alpha 1 x\nbeta 2 y\ngamma 3 z\ndelta 4 w\nalpha 5 v\n";
    fs::write(&a_txt, a_content).unwrap();
    let a_s = a_txt.to_string_lossy().into_owned();

    // 1. sed step address first~step
    let (c, out, err) = run_with_stdin(&["sed", "-n", "1~2p", &a_s], b"");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "alpha 1 x\ngamma 3 z\nalpha 5 v\n");

    // 2. sed blocks { ... }
    let (c, out, err) = run_with_stdin(&["sed", "-n", "/a/{s/a/@/;p}", &a_s], b"");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(
        out,
        "@lpha 1 x\nbet@ 2 y\ng@mma 3 z\ndelt@ 4 w\n@lpha 5 v\n"
    );

    // 3. sed hold space and flow commands
    let (c, out, err) = run_with_stdin(&["sed", "-n", "h;n;G;p", &a_s], b"");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "beta 2 y\nalpha 1 x\ndelta 4 w\ngamma 3 z\n");

    // 4. awk delete arr[k], delete arr, (k in arr), element creation on reference
    let (c, out, err) = run_with_stdin(
        &[
            "awk",
            "BEGIN{a[1];a[2];delete a[1]; for(k in a) print k; print (1 in a), (2 in a)}",
        ],
        b"",
    );
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "2\n0 1\n");

    // 5. awk range patterns
    let (c, out, err) = run_with_stdin(&["awk", "/beta/,/delta/", &a_s], b"");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "beta 2 y\ngamma 3 z\ndelta 4 w\n");

    // 6. awk string vs numeric / strnum comparison
    let (c, out, err) = run_with_stdin(&["awk", "BEGIN{print (\"10\"<\"9\"), (10<9)}"], b"");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "1 0\n");
    let (c, out, err) = run_with_stdin(&["awk", "$1>5"], b"10\n9\n");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "10\n9\n");

    // 7. awk getline (main stream, var, < file, cmd | getline)
    let (c, out, err) = run_with_stdin(&["awk", "NR==1{getline; print \"got\", $0}"], b"a\nb\nc\n");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "got b\n");

    let extra = dir.path().join("gl.txt");
    fs::write(&extra, "one\ntwo\n").unwrap();
    let extra_s = extra.to_string_lossy().replace('\\', "/");
    let gl_prog = format!("BEGIN{{ while ((getline v < \"{extra_s}\") > 0) print v }}");
    let (c, out, err) = run_with_stdin(&["awk", &gl_prog], b"");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "one\ntwo\n");

    let (c, out, err) = run_with_stdin(
        &["awk", "BEGIN{ \"echo piped_ok\" | getline v; print v }"],
        b"",
    );
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "piped_ok\n");

    // 8. awk user-defined functions (recursion, locals, array by reference)
    let (c, out, err) = run_with_stdin(
        &["awk", "function sq(x){return x*x} BEGIN{print sq(7)}"],
        b"",
    );
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "49\n");

    let (c, out, err) = run_with_stdin(
        &[
            "awk",
            "function push(a, v,   n){n=length(a)+1; a[n]=v} BEGIN{n=5; push(x, 10); push(x, 20); print x[1], x[2], n}",
        ],
        b"",
    );
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "10 20 5\n");

    // 9. awk printf %e/%E/%g and OFMT/CONVFMT
    let (c, out, err) = run_with_stdin(
        &[
            "awk",
            "BEGIN{printf \"%s %d %x %o %e %c\\n\", \"a\", 42, 255, 8, 1234.5, 65}",
        ],
        b"",
    );
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "a 42 ff 10 1.234500e+03 A\n");
    let (c, out, err) = run_with_stdin(
        &[
            "awk",
            "BEGIN{printf \"%g %g %g %E\\n\", 0.0001234, 1e-5, 123456789, 1234.5}",
        ],
        b"",
    );
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "0.0001234 1e-05 1.23457e+08 1.234500E+03\n");

    // 10. diff missing file exits with code 2 and stderr message
    let nope = dir.path().join("nope.txt");
    let (c, _, err) = run_with_stdin(&["diff", &a_s, &nope.to_string_lossy()], b"");
    assert_eq!(c, 2);
    assert!(!err.trim().is_empty());

    // 11. gzip removes original after creating .gz (unless -k or -c)
    let gz_src = dir.path().join("comp.txt");
    let gz_out = dir.path().join("comp.txt.gz");
    fs::write(&gz_src, a_content).unwrap();
    let (c, _, err) = run_with_stdin(&["gzip", &gz_src.to_string_lossy()], b"");
    assert_eq!(c, 0, "stderr: {err}");
    assert!(!gz_src.exists(), "gzip should remove source file");
    assert!(gz_out.exists(), "gzip should create .gz file");

    // 12. gunzip and gzip -d remove .gz after decompressing (unless -k or -c)
    let (c, _, err) = run_with_stdin(&["gunzip", &gz_out.to_string_lossy()], b"");
    assert_eq!(c, 0, "stderr: {err}");
    assert!(gz_src.exists(), "gunzip should recreate original file");
    assert!(!gz_out.exists(), "gunzip should remove .gz file");
    assert_eq!(fs::read_to_string(&gz_src).unwrap(), a_content);

    // Also test gzip -d removes .gz
    let (c, _, err) = run_with_stdin(&["gzip", &gz_src.to_string_lossy()], b"");
    assert_eq!(c, 0, "stderr: {err}");
    let (c, _, err) = run_with_stdin(&["gzip", "-d", &gz_out.to_string_lossy()], b"");
    assert_eq!(c, 0, "stderr: {err}");
    assert!(gz_src.exists() && !gz_out.exists());
}

#[test]
fn gnu_compatibility_round2_regressions() {
    let dir = tempfile::tempdir().unwrap();

    // --- AWK ---
    // Outpipe & close & flush ordering
    let (c, out, err) = run_with_stdin(&["awk", "{print $2 | \"sort\"}"], b"b 2\na 1\n");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out.replace("\r\n", "\n"), "1\n2\n");

    let (c, out, err) = run_with_stdin(
        &[
            "awk",
            "BEGIN{print \"z\" | \"sort\"; print \"a\" | \"sort\"; close(\"sort\"); print \"after\"}",
        ],
        b"",
    );
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out.replace("\r\n", "\n"), "a\nz\nafter\n");

    // printf | cmd
    let (c, out, err) = run_with_stdin(
        &[
            "awk",
            "BEGIN{printf \"%s\\n\", \"b\" | \"sort\"; printf \"%s\\n\", \"a\" | \"sort\"}",
        ],
        b"",
    );
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out.replace("\r\n", "\n"), "a\nb\n");

    // system() exit code & stdout flush before child runs
    let (c, out, err) = run_with_stdin(&["awk", "BEGIN{r=system(\"exit 3\"); print r}"], b"");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "3\n");

    let (c, out, err) = run_with_stdin(
        &[
            "awk",
            "BEGIN{print \"before\"; r=system(\"echo mid\"); print \"after\", r}",
        ],
        b"",
    );
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out.replace("\r\n", "\n"), "before\nmid\nafter 0\n");

    // ENVIRON
    let env_out = Command::new(posixbox_bin())
        .args(["awk", "BEGIN{print ENVIRON[\"POSIXBOX_R2_VAR\"]}"])
        .env("POSIXBOX_R2_VAR", "hello_env")
        .output()
        .unwrap();
    assert!(env_out.status.success());
    assert_eq!(String::from_utf8_lossy(&env_out.stdout), "hello_env\n");

    // RS="" paragraph mode, single-char RS, regex RS
    let (c, out, err) = run_with_stdin(
        &["awk", "BEGIN{RS=\"\"} {print NR\": \"$1}"],
        b"p1a\np1b\n\np2a\n",
    );
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "1: p1a\n2: p2a\n");

    let (c, out, err) = run_with_stdin(&["awk", "BEGIN{RS=\";\"} {print}"], b"a;b;c");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "a\nb\nc\n");

    // NF= assignment, do-while, ** / **=
    let (c, out, err) = run_with_stdin(&["awk", "{NF=2; print}"], b"a b c\n");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "a b\n");

    let (c, out, err) = run_with_stdin(&["awk", "BEGIN{do{i++}while(i<5); print i}"], b"");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "5\n");

    let (c, out, err) = run_with_stdin(
        &["awk", "BEGIN{print 2**3, 7%-3, -7%3; x=2; x**=3; print x}"],
        b"",
    );
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "8 1 -1\n8\n");

    // --- SED ---
    let (c, out, err) = run_with_stdin(&["sed", "-n", "2,+1p"], b"a\nb\nc\nd\n");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "b\nc\n");

    let (c, out, err) = run_with_stdin(&["sed", "-n", "2,~4p"], b"1\n2\n3\n4\n5\n6\n");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "2\n3\n4\n");

    let f1 = dir.path().join("f1");
    let rf = dir.path().join("rf");
    let o2 = dir.path().join("o2");
    let o3 = dir.path().join("o3");
    fs::write(&f1, "x\n").unwrap();
    fs::write(&rf, "r1\nr2\n").unwrap();
    let f1_s = f1.to_string_lossy().replace('\\', "/");
    let rf_s = rf.to_string_lossy().replace('\\', "/");
    let o2_s = o2.to_string_lossy().replace('\\', "/");
    let o3_s = o3.to_string_lossy().replace('\\', "/");

    let (c, out, err) = run_with_stdin(&["sed", &format!("1r {f1_s}")], b"a\nb\n");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "a\nx\nb\n");

    let (c, out, err) = run_with_stdin(&["sed", &format!("R {rf_s}")], b"a\nb\nc\n");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "a\nr1\nb\nr2\nc\n");

    let (c, _, err) = run_with_stdin(&["sed", "-n", &format!("1w {o2_s}")], b"a\nb\n");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(fs::read_to_string(&o2).unwrap(), "a\n");

    let (c, _, err) = run_with_stdin(&["sed", "-n", &format!("s/b/B/w {o3_s}")], b"a\nb\n");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(fs::read_to_string(&o3).unwrap(), "B\n");

    let (c, out, err) = run_with_stdin(&["sed", "-n", "1w /dev/stderr"], b"errline\n");
    assert_eq!(c, 0);
    assert_eq!(out, "");
    assert_eq!(err, "errline\n");

    let (c, out, err) = run_with_stdin(&["sed", "-n", "l"], b"l1\tx\nl2\n");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "l1\\tx$\nl2$\n");

    let s1 = dir.path().join("s1.txt");
    let s2 = dir.path().join("s2.txt");
    fs::write(&s1, "a1\na2\n").unwrap();
    fs::write(&s2, "b1\nb2\nb3\n").unwrap();
    let (c, out, err) = run_with_stdin(
        &[
            "sed",
            "-s",
            "-n",
            "$p",
            &s1.to_string_lossy(),
            &s2.to_string_lossy(),
        ],
        b"",
    );
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "a2\nb3\n");

    let (c, out, err) = run_with_stdin(&["sed", "-z", "s/^/>/"], b"a\0b\0");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out.as_bytes(), b">a\0>b\0");

    // --- DIFF / PATCH ---
    let d1 = dir.path().join("d1");
    let d2 = dir.path().join("d2");
    fs::create_dir_all(d1.join("s")).unwrap();
    fs::create_dir_all(d2.join("s")).unwrap();
    fs::write(d1.join("f"), "a\nb\n").unwrap();
    fs::write(d2.join("f"), "a\nc\n").unwrap();
    fs::write(d1.join("s").join("g"), "same\n").unwrap();
    fs::write(d2.join("s").join("g"), "same\n").unwrap();
    fs::write(d1.join("o"), "only\n").unwrap();

    let diff_r = Command::new(posixbox_bin())
        .current_dir(dir.path())
        .args(["diff", "-r", "d1", "d2"])
        .output()
        .unwrap();
    assert_eq!(diff_r.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&diff_r.stdout),
        "diff -r d1/f d2/f\n2c2\n< b\n---\n> c\nOnly in d1: o\n"
    );

    let diff_qr = Command::new(posixbox_bin())
        .current_dir(dir.path())
        .args(["diff", "-qr", "d1", "d2"])
        .output()
        .unwrap();
    assert_eq!(diff_qr.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&diff_qr.stdout),
        "Files d1/f and d2/f differ\nOnly in d1: o\n"
    );

    let n1 = dir.path().join("n1");
    let n2 = dir.path().join("n2");
    fs::write(&n1, "1\n2\n3\n4\n5\n6\n7\n8\n").unwrap();
    fs::write(&n2, "1\n2\nX\n4\n5\n6\n7\nY\n").unwrap();
    let (c, out, _) = run_with_stdin(
        &["diff", "-C1", &n1.to_string_lossy(), &n2.to_string_lossy()],
        b"",
    );
    assert_eq!(c, 1);
    assert!(
        out.contains("***************\n*** 2,4 ****\n  2\n! 3\n  4\n--- 2,4 ----\n  2\n! X\n  4\n")
    );

    let e1 = dir.path().join("e1");
    let e2 = dir.path().join("e2");
    fs::write(&e1, "a\n").unwrap();
    fs::write(&e2, "a").unwrap();
    let (c, out, _) = run_with_stdin(&["diff", &e1.to_string_lossy(), &e2.to_string_lossy()], b"");
    assert_eq!(c, 1);
    assert_eq!(out, "1c1\n< a\n---\n> a\n\\ No newline at end of file\n");

    let (c, udiff, _) = run_with_stdin(
        &["diff", "-u", &e1.to_string_lossy(), &e2.to_string_lossy()],
        b"",
    );
    assert_eq!(c, 1);
    assert!(udiff.contains("@@ -1 +1 @@\n-a\n+a\n\\ No newline at end of file\n"));

    let pfile = dir.path().join("e.patch");
    fs::write(&pfile, &udiff).unwrap();
    let target = dir.path().join("te");
    fs::write(&target, "a\n").unwrap();

    // --dry-run prints "checking file ..." and does not modify target
    let (c, out, err) = run_with_stdin(
        &[
            "patch",
            "--dry-run",
            &target.to_string_lossy(),
            &pfile.to_string_lossy(),
        ],
        b"",
    );
    assert_eq!(c, 0, "stderr: {err}");
    assert!(out.starts_with("checking file "));
    assert_eq!(fs::read(&target).unwrap(), b"a\n");

    // Applying noeol patch produces file without trailing newline
    let (c, _, err) = run_with_stdin(
        &["patch", &target.to_string_lossy(), &pfile.to_string_lossy()],
        b"",
    );
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(fs::read(&target).unwrap(), b"a");

    // --- COLUMN ---
    let (c, out, err) = run_with_stdin(&["column", "-c", "10"], b"a\nb\nc\nd\n");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "a\nb\nc\nd\n");

    let (c, out, err) = run_with_stdin(&["column", "-c", "16"], b"a\nb\nc\nd\n");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "a\tc\nb\td\n");

    // --- XXD ---
    let (c, out, err) = run_with_stdin(&["xxd", "-i"], b"abcdefghijklmnopqrstuvwxyz");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(
        out,
        "  0x61, 0x62, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x6b, 0x6c,\n  0x6d, 0x6e, 0x6f, 0x70, 0x71, 0x72, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78,\n  0x79, 0x7a\n"
    );

    let xi = dir.path().join("xi.bin");
    fs::write(&xi, b"abc").unwrap();
    let xi_out = Command::new(posixbox_bin())
        .current_dir(dir.path())
        .args(["xxd", "-i", "xi.bin"])
        .output()
        .unwrap();
    assert!(xi_out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&xi_out.stdout),
        "unsigned char xi_bin[] = {\n  0x61, 0x62, 0x63\n};\nunsigned int xi_bin_len = 3;\n"
    );

    let (c, out, err) = run_with_stdin(&["xxd", "-b"], b"abc");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(
        out,
        "00000000: 01100001 01100010 01100011                             abc\n"
    );

    let (c, out, err) = run_with_stdin(&["xxd", "-e"], b"abcdefgh");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(
        out,
        "00000000: 64636261 68676665                    abcdefgh\n"
    );

    // --- DOS2UNIX / UNIX2DOS BOM ---
    let (c, out, err) = run_with_stdin(&["dos2unix"], b"\xef\xbb\xbfa\r\n");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out.as_bytes(), b"a\n");

    let (c, out, err) = run_with_stdin(&["dos2unix", "-b"], b"\xef\xbb\xbfa\r\n");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out.as_bytes(), b"\xef\xbb\xbfa\n");

    let (c, out, err) = run_with_stdin(&["dos2unix", "-m"], b"a\r\n");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out.as_bytes(), b"\xef\xbb\xbfa\n");

    let (c, out, err) = run_with_stdin(&["unix2dos"], b"\xef\xbb\xbfa\n");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out.as_bytes(), b"\xef\xbb\xbfa\r\n");

    // --- GERAL: single error prefix across applets ---
    for (applet, args) in [
        ("sed", vec!["sed", "Q"]),
        ("awk", vec!["awk", "BEGIN{"]),
        ("xxd", vec!["xxd", "--bogus"]),
        ("diff", vec!["diff", "--bogus"]),
        ("patch", vec!["patch", "--bogus"]),
        ("dos2unix", vec!["dos2unix", "-Z"]),
        ("gunzip", vec!["gunzip", "-Z"]),
        ("dd", vec!["dd", "bogus=1"]),
    ] {
        let (c, _, err) = run_with_stdin(&args, b"");
        assert_ne!(c, 0, "{applet} should fail");
        let single = format!("{applet}: ");
        let double = format!("{applet}: {applet}:");
        assert!(
            err.starts_with(&single) && !err.contains(&double),
            "{applet} stderr had bad prefix: {err:?}"
        );
    }
}

#[test]
fn gnu_compatibility_round3_regressions() {
    let dir = tempfile::tempdir().unwrap();
    let kv = dir.path().join("kv");
    let l3 = dir.path().join("l3");
    let ab = dir.path().join("ab");
    let nofile = dir.path().join("nofile.txt");
    fs::write(&kv, "k1 v1\nk2 v2\nk1 v3\n").unwrap();
    fs::write(&l3, "x\ny\nz\n").unwrap();
    fs::write(&ab, "a\nb\n").unwrap();
    let kv_s = kv.to_string_lossy().into_owned();
    let l3_s = l3.to_string_lossy().into_owned();
    let ab_s = ab.to_string_lossy().into_owned();
    let nofile_s = nofile.to_string_lossy().into_owned();

    // --- AWK ---
    // printf(...) and print(...) with parentheses and concat ambiguity
    let (c, out, err) = run_with_stdin(
        &[
            "awk",
            "BEGIN{printf(\"%d%%\\n\", 50); printf(\"%s-%s\\n\", \"a\", \"b\")}",
        ],
        b"",
    );
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "50%\na-b\n");

    let (c, out, err) = run_with_stdin(&["awk", "BEGIN{print(\"a\", \"b\"); print(1)(2)}"], b"");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "a b\n12\n");

    let redir_out = dir.path().join("awk_paren_out.txt");
    let redir_s = redir_out.to_string_lossy().replace('\\', "/");
    let (c, _, err) = run_with_stdin(
        &[
            "awk",
            &format!("BEGIN{{print(\"p\", \"q\") > \"{redir_s}\"; printf(\"%d\\n\", 7) >> \"{redir_s}\"}}"),
        ],
        b"",
    );
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(fs::read_to_string(&redir_out).unwrap(), "p q\n7\n");

    // /dev/stderr, /dev/stdout, /dev/fd/1, /dev/fd/2, /dev/stdin, "-"
    let (c, out, err) = run_with_stdin(&["awk", "{print > \"/dev/stderr\"}", &l3_s], b"");
    assert_eq!(c, 0);
    assert_eq!(out, "");
    assert_eq!(err, "x\ny\nz\n");

    let (c, out, err) = run_with_stdin(
        &[
            "awk",
            "{print > \"/dev/stdout\"; printf \"%s\\n\", \"p\" > \"/dev/stderr\"}",
            &l3_s,
        ],
        b"",
    );
    assert_eq!(c, 0);
    assert_eq!(out, "x\ny\nz\n");
    assert_eq!(err, "p\np\np\n");

    let (c, out, err) = run_with_stdin(
        &[
            "awk",
            "BEGIN{while ((getline v < \"/dev/stdin\") > 0) print \"in:\" v}",
        ],
        b"u\nv\n",
    );
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "in:u\nin:v\n");

    let (c, out, err) = run_with_stdin(
        &[
            "awk",
            "BEGIN{while ((getline v < \"-\") > 0) print \"dash:\" v}",
        ],
        b"m\nn\n",
    );
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "dash:m\ndash:n\n");

    // split("", ...) and FS=""
    let (c, out, err) = run_with_stdin(
        &[
            "awk",
            "BEGIN{n=split(\"abc\", c, \"\"); print n, c[1], c[3]}",
        ],
        b"",
    );
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "3 a c\n");

    let (c, out, err) = run_with_stdin(
        &["awk", "-F", "", "{print NF, $1, $NF}"],
        "olá\n".as_bytes(),
    );
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "3 o á\n");

    // Unary + and - numeric coercion
    let (c, out, err) = run_with_stdin(
        &[
            "awk",
            "BEGIN{x=\"3x\"; print x+0, +\"1e3\", -\"2\", \"0x1A\"+0, \".5\"+0}",
        ],
        b"",
    );
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "3 1000 -2 0 0.5\n");

    // printf missing arguments -> fatal rc=2 + exact stderr message
    let (c, out, err) = run_with_stdin(&["awk", "BEGIN{printf \"%s|%d\\n\"}"], b"");
    assert_eq!(c, 2);
    assert_eq!(out, "");
    assert_eq!(
        err.trim(),
        "awk: fatal: not enough arguments to satisfy format string"
    );

    // Other awk fatal errors -> rc=2; syntax error -> rc=1
    let (c, _, _) = run_with_stdin(&["awk", "BEGIN{print 1/0}"], b"");
    assert_eq!(c, 2);
    let (c, _, _) = run_with_stdin(&["awk", "{print}", &nofile_s], b"");
    assert_eq!(c, 2);
    let (c, _, _) = run_with_stdin(&["awk", "BEGIN{"], b"");
    assert_eq!(c, 1);

    // --- SED ---
    // 0,/re/ and empty regex //
    let (c, out, err) = run_with_stdin(&["sed", "0,/k1/s//K1/", &kv_s], b"");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "K1 v1\nk2 v2\nk1 v3\n");

    let (c, out, err) = run_with_stdin(&["sed", "-n", "/k2/{s//K2/;p}", &kv_s], b"");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "K2 v2\n");

    // Case escapes \U \u \L \l \E
    let (c, out, err) = run_with_stdin(&["sed", "-E", r"s/(k)([0-9])/\U\1\E\2/", &kv_s], b"");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "K1 v1\nK2 v2\nK1 v3\n");

    let (c, out, err) = run_with_stdin(&["sed", r"s/.*/\u&/", &l3_s], b"");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "X\nY\nZ\n");

    let (c, out, err) = run_with_stdin(&["sed", "-E", r"s/(\w+) (\w+)/\L\1 \U\2/"], b"ABC def\n");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "abc DEF\n");

    // Long options
    let (c, out, err) = run_with_stdin(
        &[
            "sed",
            "--expression=s/x/1/",
            "--quiet",
            "--expression=p",
            &l3_s,
        ],
        b"",
    );
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "1\ny\nz\n");

    let (c, out, err) = run_with_stdin(
        &[
            "sed",
            "--regexp-extended",
            "--silent",
            r"s/(y)/<\1>/p",
            &l3_s,
        ],
        b"",
    );
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "<y>\n");

    let sed_prog = dir.path().join("prog.sed");
    fs::write(&sed_prog, "s/z/Z/\n").unwrap();
    let (c, out, err) = run_with_stdin(
        &[
            "sed",
            "--posix",
            "--debug",
            &format!("--file={}", sed_prog.to_string_lossy()),
            &l3_s,
        ],
        b"",
    );
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "x\ny\nZ\n");

    let (c, out, _) = run_with_stdin(&["sed", "--version"], b"");
    assert_eq!(c, 0);
    assert!(out.contains("sed"));

    // y/src/dst/ escapes
    let (c, out, err) = run_with_stdin(&["sed", r"N;y/\n/,/", &ab_s], b"");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "a,b\n");

    // Missing input file: prints GNU error on stderr, continues on remaining files, exits rc=2
    let (c, out, err) = run_with_stdin(&["sed", "p", &nofile_s, &ab_s], b"");
    assert_eq!(c, 2);
    assert_eq!(out, "a\na\nb\nb\n");
    assert_eq!(
        err.trim(),
        format!("sed: can't read {nofile_s}: No such file or directory")
    );

    // Early quit before missing file -> rc=0
    let (c, out, err) = run_with_stdin(&["sed", "1q", &ab_s, &nofile_s], b"");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(out, "a\n");

    // --- FILE ---
    let dos_short = dir.path().join("dos4.bin");
    fs::write(&dos_short, b"MZ\x90\x00").unwrap();
    let (c, out, _) = run_with_stdin(&["file", &dos_short.to_string_lossy()], b"");
    assert_eq!(c, 0);
    assert!(out.ends_with(": , MZ for MS-DOS\n"), "got: {out:?}");

    let mut dos64_bytes = vec![0u8; 64];
    dos64_bytes[0] = b'M';
    dos64_bytes[1] = b'Z';
    let dos64 = dir.path().join("dos64.bin");
    fs::write(&dos64, &dos64_bytes).unwrap();
    let (c, out, _) = run_with_stdin(&["file", &dos64.to_string_lossy()], b"");
    assert_eq!(c, 0);
    assert!(
        out.ends_with(": MS-DOS executable, MZ for MS-DOS\n"),
        "got: {out:?}"
    );

    let mz_utf8 = dir.path().join("mz_utf8.bin");
    fs::write(&mz_utf8, b"MZ\xc2\x90").unwrap();
    let (c, out, _) = run_with_stdin(&["file", &mz_utf8.to_string_lossy()], b"");
    assert_eq!(c, 0);
    assert!(
        out.ends_with(": Unicode text, UTF-8 text, with no line terminators\n"),
        "got: {out:?}"
    );

    // --- PS / IP ---
    let (c, out, err) = run_with_stdin(&["ps", "-o", "pid,ppid,rss,comm"], b"");
    assert_eq!(c, 0, "stderr: {err}");
    let hdr = out.lines().next().unwrap();
    assert_eq!(
        hdr.split_whitespace().collect::<Vec<_>>(),
        vec!["PID", "PPID", "RSS", "COMM"]
    );
    assert!(
        hdr.starts_with(' '),
        "numeric header PID should be right-aligned: {hdr:?}"
    );

    let (c, out, err) = run_with_stdin(&["ps", "aux"], b"");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(
        out.lines()
            .next()
            .unwrap()
            .split_whitespace()
            .collect::<Vec<_>>(),
        vec![
            "USER", "PID", "%CPU", "%MEM", "VSZ", "RSS", "TTY", "STAT", "START", "TIME", "COMMAND"
        ]
    );

    let (c, out, err) = run_with_stdin(&["ps", "-ef"], b"");
    assert_eq!(c, 0, "stderr: {err}");
    assert_eq!(
        out.lines()
            .next()
            .unwrap()
            .split_whitespace()
            .collect::<Vec<_>>(),
        vec!["UID", "PID", "PPID", "C", "STIME", "TTY", "TIME", "CMD"]
    );

    let (c, out, err) = run_with_stdin(&["ip", "-br", "link"], b"");
    assert_eq!(c, 0, "stderr: {err}");
    assert!(!out.trim().is_empty());

    // --- GERAL: no duplicated error prefixes across applets ---
    let bad_gz = dir.path().join("bad.gz");
    fs::write(&bad_gz, b"not gzip").unwrap();
    let bad_gz_s = bad_gz.to_string_lossy().into_owned();
    let (c, _, err) = run_with_stdin(&["gunzip", "-t", &bad_gz_s], b"");
    assert_ne!(c, 0);
    assert!(
        err.starts_with("gunzip: ")
            && !err.contains("gunzip: gunzip:")
            && !err.contains("gunzip: gzip:"),
        "gunzip stderr had bad prefix: {err:?}"
    );

    for (applet, args) in [
        ("ps", vec!["ps", "--bogus"]),
        ("ip", vec!["ip", "--bogus"]),
        ("ss", vec!["ss", "--bogus"]),
        ("file", vec!["file"]),
        ("tree", vec!["tree", "--bogus"]),
        ("which", vec!["which"]),
        ("shred", vec!["shred"]),
        ("chmod", vec!["chmod"]),
        ("nc", vec!["nc", "--bogus"]),
        ("rsync", vec!["rsync"]),
        ("uname", vec!["uname", "--bogus"]),
        ("id", vec!["id", "--bogus"]),
        ("free", vec!["free", "--bogus"]),
        ("lscpu", vec!["lscpu", "--bogus"]),
        ("lsblk", vec!["lsblk", "--bogus"]),
        ("lsof", vec!["lsof", "--bogus"]),
        ("pgrep", vec!["pgrep"]),
        ("pkill", vec!["pkill"]),
        ("kill", vec!["kill"]),
        ("timeout", vec!["timeout"]),
        ("watch", vec!["watch"]),
        ("strings", vec!["strings", "--bogus"]),
        ("hexdump", vec!["hexdump", "--bogus"]),
        ("column", vec!["column", "--bogus"]),
        ("rev", vec!["rev", "--bogus"]),
        ("unix2dos", vec!["unix2dos", "-Z"]),
        ("gzip", vec!["gzip", "-Z"]),
        ("zcat", vec!["zcat", "-Z"]),
    ] {
        let (c, _, err) = run_with_stdin(&args, b"");
        assert_ne!(c, 0, "{applet} should fail");
        let single = format!("{applet}: ");
        let double = format!("{applet}: {applet}:");
        assert!(
            err.starts_with(&single) && !err.contains(&double),
            "{applet} stderr had bad prefix: {err:?}"
        );
    }
}

#[test]
fn gnu_compatibility_round4_regressions() {
    let dir = tempfile::tempdir().unwrap();
    let p = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
    fs::write(p("old"), "1\n2\n3\n4\n5\n").unwrap();
    fs::write(p("new"), "1\n2\nT\n4\n5\n").unwrap();
    let (_, udiff, _) = run_with_stdin(&["diff", "-u", &p("old"), &p("new")], b"");
    fs::write(p("p.diff"), &udiff).unwrap();

    // patch -o - : patched content on stdout, status message on stderr
    let (code, out, err) = run_with_stdin(&["patch", "-o", "-", &p("old"), &p("p.diff")], b"");
    assert_eq!(code, 0, "stderr: {err}");
    assert_eq!(out, "1\n2\nT\n4\n5\n");
    assert!(err.contains("patching file - (read from"), "stderr: {err}");

    // patch -b / -z : backup of the original
    fs::copy(p("old"), p("w1")).unwrap();
    let (code, out, _) = run_with_stdin(&["patch", "-b", &p("w1"), &p("p.diff")], b"");
    assert_eq!(code, 0);
    assert!(out.contains("patching file"));
    assert_eq!(fs::read_to_string(p("w1")).unwrap(), "1\n2\nT\n4\n5\n");
    assert_eq!(fs::read_to_string(p("w1.orig")).unwrap(), "1\n2\n3\n4\n5\n");
    fs::copy(p("old"), p("w2")).unwrap();
    let (code, _, _) = run_with_stdin(&["patch", "-b", "-z", ".bak", &p("w2"), &p("p.diff")], b"");
    assert_eq!(code, 0);
    assert!(dir.path().join("w2.bak").exists());

    // diff -s
    let (code, out, _) = run_with_stdin(&["diff", "-s", &p("old"), &p("old")], b"");
    assert_eq!(code, 0);
    assert!(out.contains("are identical"), "stdout: {out}");

    // timeout exit statuses (GNU): KILL -> 137, missing command -> 127
    let (code, _, _) = run_with_stdin(
        &[
            "timeout",
            "-s",
            "KILL",
            "0.3",
            "ping",
            "-n",
            "5",
            "127.0.0.1",
        ],
        b"",
    );
    assert_eq!(code, 137);
    let (code, _, _) = run_with_stdin(
        &[
            "timeout",
            "--preserve-status",
            "0.3",
            "ping",
            "-n",
            "5",
            "127.0.0.1",
        ],
        b"",
    );
    assert_eq!(code, 143);
    let (code, _, err) = run_with_stdin(&["timeout", "2", "zz-no-such-cmd-zz"], b"");
    assert_eq!(code, 127);
    assert!(err.contains("No such file or directory"), "stderr: {err}");

    // xxd -s -N (from end), -s 0xN, -o
    fs::write(p("x.bin"), b"abcdefgh").unwrap();
    let (_, out, _) = run_with_stdin(&["xxd", "-s", "-2", &p("x.bin")], b"");
    assert_eq!(
        out.trim_end(),
        "00000006: 6768                                     gh"
    );
    let (_, out, _) = run_with_stdin(
        &["xxd", "-s", "0x4", "-l", "2", "-o", "0x10", &p("x.bin")],
        b"",
    );
    assert!(out.starts_with("00000014: 6566"), "stdout: {out}");

    // POSIX error text regardless of Windows UI language
    let missing = p("missing.txt");
    for args in [
        vec!["gzip", "-c", missing.as_str()],
        vec!["awk", "1", missing.as_str()],
        vec!["xxd", missing.as_str()],
        vec!["diff", missing.as_str(), missing.as_str()],
    ] {
        let (_, _, err) = run_with_stdin(&args, b"");
        assert!(
            err.contains("No such file or directory") && !err.contains("os error"),
            "{args:?} stderr: {err}"
        );
    }

    // awk atan2
    let (_, out, _) = run_with_stdin(&["awk", "BEGIN{printf \"%.5f\n\", atan2(0,-1)}"], b"");
    assert_eq!(out, "3.14159\n");
}

#[test]
fn column_table_right_alignment() {
    let input = b"a 1\nbb 22\nccc 3\n";
    let (code, out, _) = run_with_stdin(&["column", "-t", "-R", "2"], input);
    assert_eq!(code, 0);
    assert_eq!(out, "a     1\nbb   22\nccc   3\n");
    let (_, out, _) = run_with_stdin(&["column", "-t", "-N", "A,B", "-R", "B"], input);
    assert_eq!(out, "A     B\na     1\nbb   22\nccc   3\n");
}

#[test]
fn spawned_commands_follow_path_order_like_execvp() {
    // A `whoami.cmd` earlier in PATH must win over System32\whoami.exe, as in a
    // POSIX shell; CreateProcess alone would pick System32 first.
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("whoami.cmd"),
        "@echo fake-whoami-from-path\r\n",
    )
    .unwrap();
    let system32 =
        std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()) + r"\System32";
    let path = format!("{};{}", dir.path().display(), system32);
    for args in [vec!["timeout", "5", "whoami"], vec!["time", "whoami"]] {
        let out = Command::new(posixbox_bin())
            .args(&args)
            .env("PATH", &path)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("fake-whoami-from-path"),
            "{args:?} did not use PATH order; stdout: {stdout}"
        );
    }
}

#[test]
fn pgrep_pkill_full_match_real_command_lines_but_not_the_caller() {
    let marker = format!("posixbox-e2e-marker-{}", std::process::id());
    // A long-running child whose *arguments* (not its image name) carry the marker.
    let mut child = Command::new("cmd")
        .args(["/c", &format!("ping -n 30 127.0.0.1 >nul & rem {marker}")])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));

    let (code, out, _) = run_with_stdin(&["pgrep", "-af", &marker], b"");
    assert_eq!(code, 0, "pgrep -f must see command-line arguments");
    assert!(out.contains(&child.id().to_string()), "stdout: {out}");
    assert!(
        out.contains(&marker),
        "pgrep -a must print the full command line: {out}"
    );

    // The calling shell's own command line contains the pattern: it must not match.
    let shell_cmd = format!(
        "{} pgrep -f {marker}-caller & rem {marker}-caller",
        posixbox_bin()
    );
    let st = Command::new("cmd")
        .args(["/c", &shell_cmd])
        .output()
        .unwrap();
    // (cmd's exit code is the trailing `rem`'s, so check what pgrep printed.)
    let printed = String::from_utf8_lossy(&st.stdout);
    assert!(
        printed.trim().is_empty(),
        "pgrep -f matched its own parent shell: {printed}"
    );

    let (code, _, _) = run_with_stdin(&["pkill", "-f", &marker], b"");
    assert_eq!(code, 0);
    let status = child.wait().unwrap();
    assert!(!status.success(), "child should have been terminated");
}
