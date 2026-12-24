"""ctx.files: text files inside the folders the user approved."""
import os
import tempfile
from datetime import datetime

from ._errors import AccessError, SdkError

MAX_READ = 1_000_000
MAX_LIST = 1000


class Files:
    def __init__(self, folders: dict, writes, log, denied=()):
        self._folders, self._writes, self._log = folders, writes, log
        self._denied = [os.path.realpath(d) for d in denied]  # the harness itself, even inside an approved folder

    def list(self, folder, path=""):
        root, full = self._resolve(folder, path)
        out = []
        for e in sorted(_io(os.scandir, full), key=lambda e: e.name):
            if e.name.startswith(".") or e.is_symlink() or self._is_denied(e.path):
                continue
            info = e.stat()
            rel = os.path.relpath(e.path, root)
            out.append({"id": rel, "path": rel, "name": e.name, "is_folder": e.is_dir(), "size": info.st_size,
                        "modified": datetime.fromtimestamp(info.st_mtime).astimezone().isoformat(timespec="seconds")})
        if len(out) > MAX_LIST:
            self._log(f"files.list: {len(out)} entries, returned the {MAX_LIST} changed last")
            out = sorted(out, key=lambda i: i["modified"])[-MAX_LIST:]
        return out

    def read(self, folder, path):
        _, full = self._resolve(folder, path)
        with _io(open, full, "rb") as f:
            raw = f.read(MAX_READ + 1)
        if len(raw) > MAX_READ:
            raise SdkError(f"{path!r} is larger than {MAX_READ // 1_000_000} MB.")
        if b"\0" in raw:
            raise SdkError(f"{path!r} is not a text file. ctx.files.read reads text only.")
        return raw.decode("utf-8-sig", errors="replace")

    def write(self, folder, path, text, overwrite=False):
        root, full = self._resolve(folder, path)
        if self._folders[folder].get("access") != "write":
            raise SdkError(f"The folder {folder!r} was approved for reading only.")
        if full == root or os.path.isdir(full):
            raise SdkError(f"{path!r} is a folder. Give a file name such as 'report.txt'.")
        if not isinstance(text, str):
            raise SdkError("ctx.files.write needs text. Use json.dumps(value) for data.")
        if os.path.exists(full) and not overwrite:
            raise SdkError(f"{path!r} already exists. Pass overwrite=True only if replacing it is what the user wants.")
        would = f"write {len(text)} characters to {folder}/{path}"
        if not self._writes.allow(would):
            return {"id": path, "path": path, "dry_run": True, "would": would}
        _io(os.makedirs, os.path.dirname(full), exist_ok=True)
        fd, tmp = _io(tempfile.mkstemp, dir=os.path.dirname(full), prefix=".tmp")
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            f.write(text)
        os.chmod(tmp, 0o644)
        os.replace(tmp, full)
        self._log(f"wrote {folder}/{path}")
        return {"id": path, "path": path, "dry_run": False}

    # ---- below: not for scripts
    def _resolve(self, folder, path) -> tuple[str, str]:
        """Real paths, so neither '..' nor a symlink leads out of the approved folder."""
        if folder not in self._folders:
            raise SdkError(f"No folder {folder!r} is approved. Approved folder keys: {', '.join(self._folders) or 'none'}.")
        chosen = self._folders[folder].get("path")
        if not chosen or not os.path.isdir(chosen):
            raise AccessError(f"the folder {folder!r} ({chosen or 'not chosen yet'}) does not exist.")
        root = os.path.realpath(chosen)
        full = os.path.realpath(os.path.join(root, str(path)))
        if not _inside(full, root):
            raise SdkError(f"{path!r} is outside the approved folder {folder!r}. Give a path relative to that folder.")
        if self._is_denied(full):
            raise SdkError(f"{path!r} belongs to the bot harness itself and is off limits.")
        return root, full

    def _is_denied(self, path: str) -> bool:
        return any(_inside(os.path.realpath(path).casefold(), d.casefold()) for d in self._denied)  # APFS ignores case


def _inside(path: str, folder: str) -> bool:
    return path == folder or path.startswith(folder.rstrip(os.sep) + os.sep)


def _io(call, *args, **kwargs):
    try:
        return call(*args, **kwargs)
    except FileNotFoundError as e:
        raise SdkError(f"There is no file or folder {os.path.basename(e.filename or '')!r}. "
                       "Use the 'path' values from ctx.files.list.") from None
    except (NotADirectoryError, IsADirectoryError):
        raise SdkError("That path is a file where a folder is needed, or the other way round.") from None
    except PermissionError:
        raise AccessError("macOS did not allow access to this folder. Allow it in System Settings > "
                          "Privacy & Security > Files and Folders.") from None
