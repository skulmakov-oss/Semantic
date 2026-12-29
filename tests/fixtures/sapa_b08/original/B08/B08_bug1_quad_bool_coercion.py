from enum import Enum
class Quad(Enum):
    N = 0; F = 1; T = 2; S = 3
sensor = Quad.S
if sensor:
    print('ON_SILENT_BUG')
