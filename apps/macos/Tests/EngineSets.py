"""Failure injection with tiny, non-executable metadata in temporary folders only."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from ApplePreflight import member, obj
sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'scripts'))
import engine_sets as e


class Sets(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix='fixture with spaces ')
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.frame = self.root/'Frameworks'
        self.frame.mkdir()
        self.source = e.inputs()
        self.mac = 0x100000C if e.ARCH == 'arm64' else 0x1000007
        self.first = self.commit(False)
        self.files = e.inventory(self.first)

    def stage(self, apple):
        base = Path(tempfile.mkdtemp(dir=self.root))
        gen = base/'generated'
        gen.mkdir()
        for n in (*e.HEADERS,e.SWIFT):
            (gen/n).write_text('TEST ONLY '+n)
        libs = {}
        for sdk,code in [('macosx',1),('iphoneos',2),('iphonesimulator',7)]:
            if not apple and code != 1:
                continue
            lib = base/sdk
            lib.write_bytes(b'!<arch>\n'+member('x.o',obj(code,14 if code==1 else 17,self.mac if code==1 else 0x100000C)))
            libs[sdk] = lib
        stage = base/'staged'
        stage.mkdir()
        e.assemble(stage,libs,gen)
        return stage

    def commit(self, apple):
        e.publish(self.frame,self.stage(apple),apple,self.source)
        return e.active(self.frame)

    def unchanged(self):
        self.assertEqual(e.active(self.frame),self.first)
        self.assertEqual(e.inventory(self.first),self.files)

    def test_complete_set_refuses_mac_then_explicit_rollback(self):
        both = self.commit(True)
        self.assertEqual(e.validate(both,self.source,True),'apple')
        with self.assertRaisesRegex(ValueError,'protected'):
            self.commit(False)
        self.assertEqual(e.active(self.frame),both)
        e.rollback(self.frame)
        self.unchanged()
        self.assertTrue(both.is_dir())

    def test_legacy_set_protected(self):
        old = self.stage(True)/e.XC
        frame = old.parent
        before = e.inventory(frame)
        with self.assertRaisesRegex(ValueError,'protected'):
            e.guard_mac(frame)
        self.assertEqual(before,e.inventory(frame))

    def test_incomplete_copy_preserves_apple_set(self):
        both = self.commit(True)
        saved = e.inventory(both)
        with patch.object(e.shutil,'copyfile',side_effect=lambda src,dst: dst.write_bytes(b'short')):
            with self.assertRaisesRegex(ValueError,'Incomplete copy'):
                self.commit(True)
        self.assertEqual(e.active(self.frame),both)
        self.assertEqual(e.inventory(both),saved)

    def test_interrupt_and_rename_failure(self):
        for err in (KeyboardInterrupt(), OSError('no space')):
            with patch.object(os,'replace',side_effect=err),self.assertRaises(type(err)):
                self.commit(True)
            self.unchanged()

    def test_wrong_cpu_platform_header_missing_slice(self):
        for fault in ('arch','platform','header','missing'):
            stage = self.stage(True)
            sim = stage/e.XC/'ios-arm64-simulator'
            if fault == 'arch':
                (sim/e.LIB).write_bytes(b'!<arch>\n'+member('x.o',obj(7,17,0x1000007)))
            if fault == 'platform':
                (sim/e.LIB).write_bytes((stage/e.XC/'ios-arm64'/e.LIB).read_bytes())
            if fault == 'header':
                (sim/'Headers/MenoEngineFFI'/e.HEADERS[0]).write_text('different')
            if fault == 'missing':
                (sim/e.LIB).unlink()
            with self.assertRaises((ValueError,OSError)):
                e.publish(self.frame,stage,True,self.source)
            self.unchanged()

    def test_stale_inputs_cache_and_swift(self):
        with self.assertRaisesRegex(ValueError,'Missing iPad'):
            e.validate(self.first,self.source,True)
        with self.assertRaisesRegex(ValueError,'Stale'):
            e.validate(self.first,'changed')
        with patch.object(e,'inputs',return_value='changed'), self.assertRaisesRegex(ValueError,'Sources changed'):
            self.commit(False)
        self.unchanged()
        for p in (self.first/'Bindings'/e.SWIFT,next(self.first.rglob(e.LIB))):
            saved = p.read_bytes()
            p.write_bytes(saved+b'!')
            with self.assertRaisesRegex(ValueError,'Stale'):
                e.validate(self.first,self.source)
            p.write_bytes(saved)
        self.unchanged()

    def test_partial_compile_and_missing_sdk(self):
        for fail_at in (1,2,3,4):
            calls = []
            def failed(cmd):
                calls.append(cmd)
                if len(calls)==fail_at:
                    raise subprocess.CalledProcessError(1,cmd)
            with patch.object(e,'FRAME',self.frame), patch.object(e,'preflight',return_value='host'), patch.object(e,'inspect'), self.assertRaises(subprocess.CalledProcessError):
                e.build(True,failed)
            self.unchanged()
        with patch.object(e,'FRAME',self.frame),patch.object(e,'preflight',side_effect=ValueError('Missing SDK')),self.assertRaisesRegex(ValueError,'Missing SDK'):
            e.build(True,self.fail)
        self.unchanged()

    def test_cross_process_lock(self):
        script = 'import sys;sys.path.insert(0,sys.argv[1]);import engine_sets as e;\nwith e.lock(e.Path(sys.argv[2])):pass'
        cmd = [sys.executable,'-B','-c',script,str(Path(e.__file__).parent),str(self.frame)]
        with e.lock(self.frame):
            other = subprocess.run(cmd,text=True,capture_output=True)
            self.assertNotEqual(other.returncode,0)
            self.assertIn('Another engine',other.stderr)
        subprocess.run(cmd,check=True)
        self.unchanged()


if __name__ == '__main__':
    unittest.main()
