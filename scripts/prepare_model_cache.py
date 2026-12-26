# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""materialize downloaded model cache before strict index scans.

Only internal links to regular files are accepted. Index artifacts are never
processed by this operator utility; generation sealing remains strict.
"""
import argparse
import os
from pathlib import Path
import shutil
import stat
from uuid import uuid4


def materialize_cache(root: Path) -> int:
    root = root.absolute()
    if root.is_symlink() or not root.is_dir():
        raise ValueError('MODEL_CACHE_UNSAFE')
    boundary = root.resolve(strict=True)
    planned = []
    for parent, directories, files in os.walk(root, followlinks=False):
        for name in directories + files:
            path = Path(parent) / name
            mode = path.lstat().st_mode
            if stat.S_ISLNK(mode):
                target = path.resolve(strict=True)
                if not target.is_relative_to(boundary) or not target.is_file():
                    raise ValueError('MODEL_CACHE_UNSAFE')
                planned.append((path, target))
            elif not (stat.S_ISREG(mode) or stat.S_ISDIR(mode)):
                raise ValueError('MODEL_CACHE_UNSAFE')
    # Validate the entire cache before replacing any link; no writer may run.
    for path, target in planned:
        temporary = path.with_name('.materialized-' + uuid4().hex)
        try:
            fd = os.open(target, os.O_RDONLY | os.O_NOFOLLOW)
            with os.fdopen(fd, 'rb') as source:
                if not stat.S_ISREG(os.fstat(source.fileno()).st_mode):
                    raise ValueError('MODEL_CACHE_UNSAFE')
                with temporary.open('xb') as destination:
                    shutil.copyfileobj(source, destination)
                    destination.flush()
                    os.fsync(destination.fileno())
            os.replace(temporary, path)
            directory = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
            try:
                os.fsync(directory)
            finally:
                os.close(directory)
        finally:
            temporary.unlink(missing_ok=True)
    return len(planned)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('cache', type=Path)
    options = parser.parse_args()
    print('Materialized model cache links:', materialize_cache(options.cache))
