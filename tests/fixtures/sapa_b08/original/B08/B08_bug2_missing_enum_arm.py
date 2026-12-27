from enum import Enum
class Mode(Enum):
    IDLE = 0; RUN = 1; FAULT = 2
def code(m: Mode) -> int:
    if m is Mode.IDLE: return 0
    if m is Mode.RUN: return 1
print(code(Mode.FAULT))
