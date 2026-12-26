// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
// SPDX-License-Identifier: Apache-2.0
//! which file of the repository an absolute import may name.
//!
//! `import a.b` finds `…/a/b.py` only when the directory that holds `a` is on the import path. A file with the right name
//! elsewhere proves nothing: `import json` is the standard library, not `tools/json.py`.
use std::path::Path;

/// The modules of the Python standard library (3.13, with those removed since 3.8).
pub const STANDARD_LIBRARY: &[&str] = &[
    "__future__", "abc", "antigravity", "argparse", "array", "ast", "asyncio", "atexit", "base64", "bdb", "binascii",
    "bisect", "builtins", "bz2", "cProfile", "calendar", "cmath", "cmd", "code", "codecs", "codeop", "collections",
    "colorsys", "compileall", "concurrent", "configparser", "contextlib", "contextvars", "copy", "copyreg", "csv",
    "ctypes", "curses", "dataclasses", "datetime", "dbm", "decimal", "difflib", "dis", "doctest", "email",
    "encodings", "ensurepip", "enum", "errno", "faulthandler", "fcntl", "filecmp", "fileinput", "fnmatch",
    "fractions", "ftplib", "functools", "gc", "genericpath", "getopt", "getpass", "gettext", "glob", "graphlib",
    "grp", "gzip", "hashlib", "heapq", "hmac", "html", "http", "idlelib", "imaplib", "importlib", "inspect", "io",
    "ipaddress", "itertools", "json", "keyword", "linecache", "locale", "logging", "lzma", "mailbox", "marshal",
    "math", "mimetypes", "mmap", "modulefinder", "msvcrt", "multiprocessing", "netrc", "nt", "ntpath", "nturl2path",
    "numbers", "opcode", "operator", "optparse", "os", "pathlib", "pdb", "pickle", "pickletools", "pkgutil",
    "platform", "plistlib", "poplib", "posix", "posixpath", "pprint", "profile", "pstats", "pty", "pwd",
    "py_compile", "pyclbr", "pydoc", "pydoc_data", "pyexpat", "queue", "quopri", "random", "re", "readline",
    "reprlib", "resource", "rlcompleter", "runpy", "sched", "secrets", "select", "selectors", "shelve", "shlex",
    "shutil", "signal", "site", "smtplib", "socket", "socketserver", "sqlite3", "sre_compile", "sre_constants",
    "sre_parse", "ssl", "stat", "statistics", "string", "stringprep", "struct", "subprocess", "symtable", "sys",
    "sysconfig", "syslog", "tabnanny", "tarfile", "tempfile", "termios", "textwrap", "this", "threading", "time",
    "timeit", "tkinter", "token", "tokenize", "tomllib", "trace", "traceback", "tracemalloc", "tty", "turtle",
    "turtledemo", "types", "typing", "unicodedata", "unittest", "urllib", "uuid", "venv", "warnings", "wave",
    "weakref", "webbrowser", "winreg", "winsound", "wsgiref", "xml", "xmlrpc", "zipapp", "zipfile", "zipimport",
    "zlib", "zoneinfo", "asynchat", "asyncore", "distutils", "imp", "smtpd", "tomllib",
];

/// Directories that hold the packages of a project beside its tests and scripts.
const SOURCE_ROOTS: &[&str] = &["src", "lib", "python", "scripts", "app", "backend", "server"];

/// Whether an import written in `from` may find the top-level name `top` in the directory `root` (`has` tells the files
/// of the repository).
///
/// - A name of the standard library is the library's, unless the repository is the library itself (`root/os.py`).
/// - Otherwise `root` holds the importing file (its directory or one above), is a source directory beside one of those
///   (`src`, `lib`, …), or is the root of a project (`pyproject.toml`, `setup.py`, `setup.cfg`).
pub fn visible(from: &str, root: &str, top: &str, has: &dyn Fn(&str) -> bool) -> bool {
    let root = root.trim_end_matches('/');
    let here = Path::new(from).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let holds = |outer: &str, inner: &str| inner == outer || inner.strip_prefix(outer).is_some_and(|rest| rest.starts_with('/'));
    if STANDARD_LIBRARY.contains(&top) {
        return has(&format!("{root}/os.py")) && holds(root, &here);
    }
    if holds(root, &here) {
        return true;
    }
    if let Some((above, name)) = root.rsplit_once('/') {
        if SOURCE_ROOTS.contains(&name) && holds(above, &here) {
            return true;
        }
    }
    ["pyproject.toml", "setup.py", "setup.cfg"].iter().any(|marker| {
        let file = format!("{root}/{marker}");
        has(&file) || Path::new(&file).is_file()
    })
}
