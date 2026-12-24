"""Second wall inside the child process, behind the static check and in front of the macOS sandbox.

The sandbox can filter ports but not host names, so the host names are enforced here, below every helper:
a Python audit hook cannot be removed once it is installed.
"""
import builtins
import resource
import signal
import socket
import sys

from ._errors import SdkError
from ._rules import SAFE_BUILTINS, host_ok, import_ok

_BLOCKED = ("subprocess.", "os.system", "os.exec", "os.fork", "os.posix_spawn", "os.spawn", "os.kill", "pty.", "ctypes.",
            "socket.bind", "socket.sendto", "socket.sendmsg", "socket.gethostby", "socket.getnameinfo")


def limit_process(timeout: float) -> None:
    signal.alarm(int(timeout) + 5)  # if the harness itself dies, this process still ends
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    resource.setrlimit(resource.RLIMIT_FSIZE, (50_000_000, 50_000_000))


def limit_network(hosts: list[str]) -> None:
    resolved: set[str] = set()
    real = socket.getaddrinfo

    def getaddrinfo(host, *args, **kwargs):
        answer = real(host, *args, **kwargs)  # the hook below refuses a host that is not approved
        resolved.update(row[4][0] for row in answer)
        return answer
    socket.getaddrinfo = getaddrinfo

    def hook(event, args):
        if event == "socket.getaddrinfo":
            name = args[0].decode() if isinstance(args[0], bytes) else str(args[0])
            if not host_ok(name, hosts):
                raise SdkError(f"The host {name!r} is not approved for this bot.")
        elif event == "socket.connect":
            if not isinstance(args[1], tuple) or args[1][0] not in resolved:
                raise SdkError("Connections are only allowed to approved hosts, by name.")
        elif event.startswith(_BLOCKED):
            raise SdkError(f"{event} is not allowed in a script.")
    sys.addaudithook(hook)


def script_builtins() -> dict:
    """The builtins a script sees: no open, eval or getattr, and only the allowed imports."""
    def guarded_import(name, globals=None, locals=None, fromlist=(), level=0):
        if level or not import_ok(name, fromlist):
            raise SdkError(f"import {name} is not allowed in a script.")
        return builtins.__import__(name, globals, locals, fromlist, level)
    safe = {n: getattr(builtins, n) for n in SAFE_BUILTINS}
    return {**safe, "__import__": guarded_import, "__build_class__": builtins.__build_class__}
