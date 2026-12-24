"""Errors a helper raises. The prefix tells the builder who can fix it: the user, time, or the script's author."""

ACCESS = "Access needed: "
NETWORK = "Network problem: "


class SdkError(Exception):
    """The script used a helper wrongly. The message says what to write instead."""


class AccessError(SdkError):
    """Only the user can fix this: a missing password, a refused sign-in, a missing folder."""

    def __str__(self) -> str:
        return ACCESS + super().__str__()


class NetworkError(SdkError, ConnectionError):
    """The other side did not answer. Trying again later may work. Scripts can catch ConnectionError."""

    def __str__(self) -> str:
        return NETWORK + str(self.args[0] if self.args else "")
