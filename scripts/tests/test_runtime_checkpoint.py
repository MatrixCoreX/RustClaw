import contextlib
import importlib.util
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0,str(Path(__file__).resolve().parents[1]))
import runtime_checkpoint as checkpoint
from runtime_checkpoint_storage import restore_checkpoint,verify_checkpoint

class Checkpoints(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory();self.addCleanup(self.tmp.cleanup);self.base=Path(self.tmp.name).resolve()
        self.root=self.base/'root';self.root.mkdir();self.destination=self.base/'backups';self.destination.mkdir(mode=0o700)
        (self.root/'configs').mkdir();(self.root/'data').mkdir();(self.root/'configs/config.toml').write_text('[database]\nsqlite_path="data/tasks.db"\n')
        (self.root/'configs/private.toml').write_text('secret="fixture-only"\n')
        with contextlib.closing(sqlite3.connect(self.root/'data/tasks.db')) as db, db:
            db.execute('CREATE TABLE tasks(status TEXT,body TEXT)');db.execute("INSERT INTO tasks VALUES('succeeded','original evidence')")
        subprocess.run(['git','init','-q',str(self.root)],check=True)
        subprocess.run(['git','-C',str(self.root),'-c','user.name=fixture','-c','user.email=fixture@example.invalid','commit','--allow-empty','-qm','fixture'],check=True)
    def create(self):
        return checkpoint.create(self.root,self.destination,mode='offline',unit='',offline=True,reserve=0)
    def test_relay_only_checkout_requires_matching_ui_ancestry_and_exact_tree(self):
        def git(*args):
            return subprocess.check_output(['git', '-C', str(self.root), '-c', 'user.name=fixture',
                '-c', 'user.email=fixture@example.invalid', *args], text=True).strip()
        def commit(path):
            git('add', path)
            git('commit', '-qm', 'fixture')
            return git('rev-parse', 'HEAD')
        marker = self.root / 'UI/dist/.agent-ui-source-commit'
        marker.parent.mkdir(parents=True)
        script = self.root / 'service.py'
        script.write_text('pass')
        build = commit('service.py')
        relay = self.root / 'llm-relay-server'
        relay.mkdir()
        (relay / 'service.py').write_text('pass')
        source = commit('llm-relay-server')
        matches = checkpoint.relay_only_checkout
        self.assertFalse(matches(self.root, build, source))
        marker.write_text(source)
        self.assertFalse(matches(self.root, build, source))
        marker.write_text(build + '\n')
        self.assertTrue(matches(self.root, build, source))
        self.assertFalse(matches(self.root, build, None))
        self.assertFalse(matches(self.root, build, '0' * 40))
        marker.unlink()
        (self.root / 'marker').write_text(build)
        marker.symlink_to(self.root / 'marker')
        self.assertFalse(matches(self.root, build, source))
        marker.unlink()
        marker.write_text(build)
        git('mv', 'service.py', 'llm-relay-server/moved.py')
        git('commit', '-qm', 'move')
        self.assertFalse(matches(self.root, build, git('rev-parse', 'HEAD')))
        self.assertFalse(matches(self.root, build, source))

    def test_deployed_revision_requires_both_verified_install_markers(self):
        revision = 'a' * 40
        unrelated_revision = 'b' * 40
        tag = self.root / '.release-tag'
        digest = self.root / '.release-manifest-digest'
        tag.write_text('ubuntu-x86_64-' + revision[:12] + '\n')
        self.assertFalse(checkpoint.deployed_revision_matches(self.root, revision))
        digest.write_text('c' * 64 + '\n')
        self.assertTrue(checkpoint.deployed_revision_matches(self.root, revision))
        self.assertFalse(checkpoint.deployed_revision_matches(self.root, unrelated_revision))
        digest.unlink()
        digest.symlink_to(tag)
        self.assertFalse(checkpoint.deployed_revision_matches(self.root, revision))

    def test_lossless_restore_and_retirement_only_after_verified_success(self):
        result=self.create();backup=Path(result['checkpoint']);verify_checkpoint(backup)
        output=self.base/'restored';report=restore_checkpoint(backup,output);self.assertFalse(report['activated'])
        self.assertEqual((output/'configs/private.toml').read_text(),'secret="fixture-only"\n')
        with contextlib.closing(sqlite3.connect(output/'data/tasks.db')) as db, db:self.assertEqual(db.execute('SELECT body FROM tasks').fetchone()[0],'original evidence')
        with self.assertRaisesRegex(RuntimeError,'output_exists'):restore_checkpoint(backup,output)
        with patch.object(checkpoint,'backup_files',side_effect=RuntimeError('checkpoint_simulated_write_failure')):
            with self.assertRaises(RuntimeError):self.create()
        self.assertTrue(backup.exists());self.assertFalse(list(self.destination.glob('.pending-*')))
    def test_node_configuration_is_restored_without_copying_transient_work_or_hardware_identity(self):
        node=self.root/'data/nni';node.mkdir();config=node/'runtime-config.json';config.write_text('{"enabled":true,"server":"https://fixture.invalid"}')
        work=node/'work';work.mkdir();(work/'old-result.json').write_text('transient result')
        (node/'hardware-private.fixture').write_text('fixture hardware binding')
        result=self.create();output=self.base/'restored-node';restore_checkpoint(Path(result['checkpoint']),output)
        self.assertEqual((output/'data/nni/runtime-config.json').read_bytes(),config.read_bytes())
        self.assertFalse((output/'data/nni/work').exists());self.assertFalse((output/'data/nni/hardware-private.fixture').exists())
    def test_node_configuration_cannot_escape_through_a_parent_symlink(self):
        outside=self.base/'outside-node';outside.mkdir();(outside/'runtime-config.json').write_text('{}')
        (self.root/'data/nni').symlink_to(outside,target_is_directory=True)
        with self.assertRaisesRegex(RuntimeError,'checkpoint_source_escaped'):self.create()
    def test_corruption_symlinks_and_low_space_are_rejected(self):
        result=self.create();backup=Path(result['checkpoint']);record=json.loads((backup/'manifest.json').read_text())['files'][0]
        (backup/record['archive']).write_bytes(b'corrupt')
        with self.assertRaises(RuntimeError):verify_checkpoint(backup)
        with self.assertRaisesRegex(RuntimeError,'low_space'):
            checkpoint.create(self.root,self.destination,mode='offline',unit='',offline=True,reserve=10**30)
    def test_active_tasks_block_backup_and_default_requires_another_filesystem(self):
        with contextlib.closing(sqlite3.connect(self.root/'data/tasks.db')) as db, db:db.execute("INSERT INTO tasks VALUES('running','in progress')")
        with self.assertRaisesRegex(RuntimeError,'foreground_not_idle'):self.create()
        with self.assertRaisesRegex(RuntimeError,'other_filesystem'):
            checkpoint.create(self.root,self.destination,mode='systemd-system',unit='fixture.service',reserve=0)
    def test_distributed_work_prevents_service_shutdown(self):
        work=self.root/'data/nni/work';work.mkdir(parents=True);(work/'current.json').write_text('{}')
        with self.assertRaisesRegex(RuntimeError,'distributed_work_active'):self.create()

    def test_stopped_service_is_restarted_after_failed_backup(self):
        calls=[]
        original=Path.stat
        # Public create uses offline for fixtures; the real controller contract is separately tested via fake destination identity.
        def stat(path,*a,**kw):
            value=original(path,*a,**kw)
            if path==self.destination:
                values=list(value);values[2]+=1;return os.stat_result(values)
            return value
        with patch.object(checkpoint,'running_revision',return_value='fixture-revision'),patch.object(Path,'stat',stat),patch.object(checkpoint,'controller',side_effect=lambda mode,unit,action:(calls.append(action) or True)),patch.object(checkpoint,'freeze',side_effect=RuntimeError('checkpoint_simulated')):
            with self.assertRaises(RuntimeError):checkpoint.create(self.root,self.destination,mode='systemd-system',unit='fixture.service',reserve=0)
        self.assertEqual(calls,['is-active','stop','start'])

    def test_manifest_traversal_and_checkpoint_symlink_are_rejected(self):
        result=self.create();backup=Path(result['checkpoint'])
        link=self.base/'alias';link.symlink_to(backup,target_is_directory=True)
        with self.assertRaisesRegex(RuntimeError,'root_symlink'):verify_checkpoint(link)
        path=backup/'manifest.json';value=json.loads(path.read_text());value['files'][0]['path']='../escaped'
        path.write_text(json.dumps(value))
        with self.assertRaisesRegex(RuntimeError,'path_invalid'):restore_checkpoint(backup,self.base/'unsafe-restore')
        self.assertFalse((self.base/'escaped').exists())


    def test_crash_marker_restarts_only_the_service_stopped_by_checkpoint(self):
        from runtime_checkpoint_storage import write_json
        marker=self.root/'data/runtime-checkpoint-resume.json'
        with patch.object(checkpoint,'controller') as controller:
            checkpoint.resume(self.root,'systemd-system','fixture.service');controller.assert_not_called()
            write_json(marker,{'schema_version':1,'service_mode':'systemd-system','service_unit':'fixture.service'})
            checkpoint.resume(self.root,'systemd-system','fixture.service')
            controller.assert_called_once_with('systemd-system','fixture.service','start')
            self.assertFalse(marker.exists())


    def test_snapshot_temporary_directory_alias_is_normalized(self):
        real=self.base/'real-temp';real.mkdir();alias=self.base/'alias-temp';alias.symlink_to(real,target_is_directory=True)
        with patch.object(checkpoint,'snapshot_parent',return_value=alias):
            result=self.create()
        self.assertEqual(verify_checkpoint(Path(result['checkpoint']))['status'],'verified')
        self.assertFalse(list(real.iterdir()))


    def test_wal_writers_continue_but_restored_snapshot_excludes_later_commits(self):
        import hashlib
        with contextlib.closing(sqlite3.connect(self.root/'data/tasks.db')) as db:
            db.execute('PRAGMA journal_mode=WAL')
        original=checkpoint.compress_file
        observed=[]
        def concurrent(source,output,guard=None):
            if source.name=='tasks.db':
                before=hashlib.sha256(source.read_bytes()).hexdigest()
                with contextlib.closing(sqlite3.connect(source,timeout=0)) as writer:
                    writer.execute("INSERT INTO tasks VALUES('succeeded','committed during compression')");writer.commit()
                    writer.execute('PRAGMA wal_checkpoint(PASSIVE)').fetchone()
                    self.assertEqual(hashlib.sha256(source.read_bytes()).hexdigest(),before)
                    observed.append(True)
                    return original(source,output,guard=guard)
            return original(source,output,guard=guard)
        with patch.object(checkpoint,'compress_file',concurrent):result=self.create()
        self.assertEqual(observed,[True])
        output=self.base/'concurrent-restore';restore_checkpoint(Path(result['checkpoint']),output)
        with contextlib.closing(sqlite3.connect(output/'data/tasks.db')) as restored:
            self.assertEqual(restored.execute('SELECT body FROM tasks').fetchall(),[('original evidence',)])
        with contextlib.closing(sqlite3.connect(self.root/'data/tasks.db')) as live:
            self.assertEqual(live.execute('SELECT count(*) FROM tasks').fetchone()[0],2)

    def test_quota_probe_refuses_before_a_service_can_be_stopped(self):
        from runtime_checkpoint_snapshot import snapshot_parent
        with patch('runtime_checkpoint_snapshot.os.posix_fallocate',side_effect=OSError(122,'quota'),create=True):
            with self.assertRaisesRegex(RuntimeError,'space_or_quota'):snapshot_parent(1000)

    def test_invalid_read_fence_budget_is_rejected_before_service_control(self):
        with patch.object(checkpoint,'controller') as controller:
            for limit in [0,-1,3601,float('inf')]:
                with self.assertRaisesRegex(RuntimeError,'read_fence_budget_invalid'):
                    checkpoint.create(self.root,self.destination,mode='offline',unit='',offline=True,reserve=0,read_fence_seconds=limit)
            controller.assert_not_called()
        self.assertFalse(list(self.destination.glob('checkpoint-*')))

    def test_default_budget_allows_compression_beyond_fifteen_minutes(self):
        original=checkpoint.compress_file
        def delayed(source,output,guard=None):
            with patch.object(checkpoint.time,'monotonic',return_value=2000):
                return original(source,output,guard=guard)
        with patch.object(checkpoint.time,'monotonic',return_value=1000),patch.object(checkpoint,'compress_file',delayed):
            result=self.create()
        self.assertEqual(verify_checkpoint(Path(result['checkpoint']))['status'],'verified')

    def test_expired_fence_releases_writers_recovers_service_and_preserves_old_backup(self):
        previous=Path(self.create()['checkpoint'])
        with contextlib.closing(sqlite3.connect(self.root/'data/tasks.db')) as db:
            db.execute('PRAGMA journal_mode=WAL')
        calls=[];original_stat=Path.stat;original_compress=checkpoint.compress_file
        def stat(path,*args,**kwargs):
            value=original_stat(path,*args,**kwargs)
            if path==self.destination:
                values=list(value);values[2]+=1;return os.stat_result(values)
            return value
        def expired(source,output,guard=None):
            self.assertEqual(calls,['is-active','stop','start'])
            with patch.object(checkpoint.time,'monotonic',return_value=1002):
                return original_compress(source,output,guard=guard)
        with patch.object(Path,'stat',stat),patch.object(checkpoint,'running_revision',return_value='fixture-revision'),patch.object(checkpoint,'controller',side_effect=lambda mode,unit,action:(calls.append(action) or True)),patch.object(checkpoint.time,'monotonic',return_value=1000),patch.object(checkpoint,'compress_file',expired):
            with self.assertRaisesRegex(RuntimeError,'read_fence_timeout'):
                checkpoint.create(self.root,self.destination,mode='systemd-system',unit='fixture.service',reserve=0,read_fence_seconds=1)
        self.assertEqual(calls,['is-active','stop','start'])
        self.assertFalse((self.root/'data/runtime-checkpoint-resume.json').exists())
        self.assertFalse(list(self.destination.glob('.pending-*')))
        self.assertEqual(verify_checkpoint(previous)['status'],'verified')
        with contextlib.closing(sqlite3.connect(self.root/'data/tasks.db',timeout=0)) as writer:
            self.assertEqual(writer.execute('SELECT body FROM tasks').fetchall(),[('original evidence',)])
            writer.execute("INSERT INTO tasks VALUES('succeeded','writer continues')");writer.commit()
            self.assertEqual(writer.execute('PRAGMA wal_checkpoint(TRUNCATE)').fetchone()[0],0)


if __name__=='__main__':unittest.main()

class OnlineSnapshotTests(unittest.TestCase):
    def test_scheduled_snapshot_includes_wal_without_service_stop(self):
        fixture = Checkpoints()
        fixture.setUp()
        self.addCleanup(fixture.doCleanups)
        original = Path.stat

        def stat(path, *a, **kw):
            value = original(path, *a, **kw)
            if path == fixture.destination:
                values = list(value)
                values[2] += 1
                return os.stat_result(values)
            return value

        with contextlib.closing(sqlite3.connect(fixture.root/'data/tasks.db')) as writer:
            writer.execute('PRAGMA journal_mode=WAL')
            writer.execute("UPDATE tasks SET body='new WAL evidence'")
            writer.commit()
            with patch.object(checkpoint, 'running_revision', return_value='a'*40), \
                    patch.object(Path, 'stat', stat), patch.object(checkpoint, 'controller', return_value=True) as service:
                result = checkpoint.create(fixture.root, fixture.destination, mode='systemd-system',
                                           unit='fixture.service', online=True, reserve=0)
                service.assert_called_once_with('systemd-system','fixture.service','is-active')
            self.assertEqual(result['runtime_pause_seconds'], 0)
            writer.execute("UPDATE tasks SET body='later write'")
            writer.commit()
            restore_checkpoint(Path(result['checkpoint']), fixture.base/'readback')
            with contextlib.closing(sqlite3.connect(fixture.base/'readback/data/tasks.db')) as db:
                self.assertEqual(db.execute('SELECT body FROM tasks').fetchone()[0], 'new WAL evidence')

    def test_concurrent_commit_rejects_mixed_snapshot(self):
        fixture = Checkpoints()
        fixture.setUp()
        self.addCleanup(fixture.doCleanups)
        path = fixture.root/'data/tasks.db'
        output = fixture.base/'snapshot'
        def mutate(root):
            with contextlib.closing(sqlite3.connect(path)) as writer, writer:
                writer.execute("UPDATE tasks SET body='changed'")
            return []
        with self.assertRaisesRegex(RuntimeError, 'checkpoint_online_source_changed'):
            checkpoint.snapshot_online(fixture.root, output, [path], [], mutate, lambda root: [path], lambda: None)
