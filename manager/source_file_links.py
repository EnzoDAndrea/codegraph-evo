# Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
"""pure source-file-link-v1 containment policy."""
import os
import stat
from pathlib import Path

MANIFEST_NAME = ".codegraph-publish.json"

class SourceFileLinkError(ValueError):
    pass


def validated_source_file_link(entry: Path, root: Path) -> bytes:
    """validate lexical containment before target metadata access."""
    try:
        text = os.readlink(entry)
        raw = text.encode("utf-8")
        if not text or Path(text).is_absolute() or text.rsplit("/", 1)[-1] in ("", ".", ".."):
            raise ValueError("Non-relative source link")
        saw_name = False
        for component in Path(text).parts:
            if component == "..":
                if saw_name:
                    raise ValueError("Non-canonical source link traversal")
            elif component != ".":
                saw_name = True
        base = Path(os.path.abspath(root))
        target = Path(os.path.abspath(entry.parent / text))
        relative = target.relative_to(base)
        if ".git" in relative.parts or relative == Path(MANIFEST_NAME):
            raise ValueError("Reserved source link target")
        current = base
        for index, component in enumerate(relative.parts):
            current = current / component
            metadata = current.lstat()
            if index < len(relative.parts) - 1:
                if not stat.S_ISDIR(metadata.st_mode):
                    raise ValueError("Linked or non-directory target ancestor")
            elif not stat.S_ISREG(metadata.st_mode) or metadata.st_nlink != 1:
                raise ValueError("Source link target must be an unlinked regular file")
        if not relative.parts:
            raise ValueError("Source link target is a directory")
        return raw
    except (OSError, ValueError, UnicodeError):
        raise SourceFileLinkError("Workspace contains an unsafe source file link") from None



def internal_directory_link(entry: Path, root: Path) -> bool:
    """a relative link, canonical as source-file-link-v1, whose target is
    a real directory inside the root (no symlink component, outside `.git`, not the root)."""
    try:
        text = os.readlink(entry)
        text.encode("utf-8")
        if not text or Path(text).is_absolute() or text.rstrip("/") != text or text.rsplit("/", 1)[-1] in ("", ".", ".."):
            return False
        saw_name = False
        for component in Path(text).parts:
            if component == "..":
                if saw_name:
                    return False
            elif component != ".":
                saw_name = True
        base = Path(os.path.abspath(root))
        relative = Path(os.path.abspath(entry.parent / text)).relative_to(base)
        if not relative.parts or ".git" in relative.parts:
            return False
        current = base
        for component in relative.parts:
            current = current / component
            if not stat.S_ISDIR(current.lstat().st_mode):
                return False
        return True
    except (OSError, ValueError, UnicodeError):
        return False


def remove_internal_directory_links(root: Path) -> list[str]:
    """remove the internal directory links of a checkout before publication (never followed;
    their content is indexed at its real path). Returns their paths relative to the root."""
    removed = []
    for directory, names, files in os.walk(root, followlinks=False):
        for name in sorted(names + files):
            entry = Path(directory) / name
            if entry.is_symlink() and internal_directory_link(entry, root):
                removed.append(entry.relative_to(root).as_posix())
    for relative in removed:
        (root / relative).unlink()
    return sorted(removed)
