"""Small metadata fixtures. These are not runnable device binaries."""
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest

GATE = Path(__file__).resolve().parents[1] / 'scripts/apple-preflight.py'


def obj(platform=1, major=14, cpu=0x100000C):
    header = struct.pack('<8I', 0xfeedfacf, cpu, 0, 1, 1, 24, 0, 0)
    return header + struct.pack('<6I', 0x32, 24, platform, major << 16, 27 << 16, 0)


def member(name, body):
    header = f'{"#1/12":16}{0:<12}{0:<6}{0:<6}{"100644":8}{12+len(body):<10}`\n'
    return header.encode() + name.encode().ljust(12, b'\0') + body


class Gate(unittest.TestCase):
    def check(self, target, data, error=None):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / ('lib.a' if data.startswith(b'!<arch>') else 'test.o')
            path.write_bytes(data)
            path.chmod(0o400)
            result = subprocess.run([sys.executable, str(GATE), target, str(path)],
                                    text=True, capture_output=True)
            self.assertEqual(path.read_bytes(), data)
            self.assertEqual(result.returncode, int(bool(error)), result.stderr)
            if error:
                self.assertIn(error, result.stderr)

    def test_new_sdk_is_allowed_but_new_minimum_is_rejected(self):
        self.check('macosx', obj())
        self.check('macosx', obj(1, 27), 'too new 27.0')
        self.check('iphoneos', obj(2, 18), 'too new 18.0')

    def test_matching_architecture_does_not_imply_matching_platform(self):
        for target, platform in [('iphoneos', 2), ('iphonesimulator', 7)]:
            self.check(target, obj(platform, 17))
            self.check(target, obj(9-platform, 17), 'wrong slice')
            self.check(target, obj(), 'wrong slice')
        self.check('macosx', obj(cpu=0x1000007), 'wrong slice')

    def test_unreferenced_member_and_bad_input(self):
        good = b'!<arch>\n' + member('ok.o', obj())
        self.check('macosx', good)
        self.check('macosx', good + member('unused.o', obj(1, 27)), 'unused.o: too new')
        self.check('macosx', good[:-1], 'bad archive')
        self.check('macosx', b'!<arch>\n', 'no objects')
        self.check('macosx', obj()[:-1], 'truncated')
        self.check('macosx', b'garbage', 'Mach-O')


if __name__ == '__main__':
    unittest.main()
