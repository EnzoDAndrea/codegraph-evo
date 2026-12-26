#!/usr/bin/env python3
# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""every vendored tree-sitter grammar compiled into a binary must be
the one in the source tree. A parser.c whose TSLanguage header (ABI version, symbol, alias,
token, external token, state, large state and production id counts) is not in the binary
was compiled from another revision (a stale cached object) or not linked at all; grammars
deliberately not linked are listed with --unlinked.

Usage: verify_vendored_grammars.py <binary> <engine root> [--unlinked crate,crate]"""
import json, re, struct, sys
from pathlib import Path

binary, root = Path(sys.argv[1]), Path(sys.argv[2])
unlinked = set()
if '--unlinked' in sys.argv:
    unlinked = set(sys.argv[sys.argv.index('--unlinked') + 1].split(','))
data = binary.read_bytes()
rows, failures = [], []
for parser in sorted(root.glob('crates/*/**/parser.c')):
    if 'target' in parser.parts or 'node_modules' in parser.parts:
        continue
    defines = {k: int(v) for k, v in re.findall(r'^#define (\w+) (\d+)', parser.read_text(errors='replace'), re.M)}
    if 'SYMBOL_COUNT' not in defines:
        continue
    header = struct.pack('<8I', defines['LANGUAGE_VERSION'], defines['SYMBOL_COUNT'], defines['ALIAS_COUNT'], defines['TOKEN_COUNT'],
                         defines['EXTERNAL_TOKEN_COUNT'], defines['STATE_COUNT'], defines['LARGE_STATE_COUNT'], defines['PRODUCTION_ID_COUNT'])
    crate = parser.relative_to(root).parts[1]
    found = data.count(header)
    rows.append({'parser': str(parser.relative_to(root)), 'abi': defines['LANGUAGE_VERSION'], 'states': defines['STATE_COUNT'], 'inBinary': found})
    if not found and crate not in unlinked:
        failures.append(str(parser.relative_to(root)))
print(json.dumps({'binary': str(binary), 'grammars': rows, 'failures': failures, 'pass': not failures}, indent=1))
sys.exit(1 if failures else 0)
