from test_environments import ControlledEnvironment
"""Worker lifecycle assertions with controlled acknowledgments, not model inference."""
import tempfile
import threading
import unittest
from pathlib import Path
from dataclasses import replace
from vox_jot_speech.jobs import Job
from vox_jot_speech.binding import ModelBinding
from unittest import mock

from vox_jot_speech.config import ENGINE_BY_IDENTITY, RuntimeConfig
from vox_jot_speech.worker_host import WorkerHost, WorkerProcess
from test_profile_requests import runtime_app, authenticated_client, model_binding_payload
from test_resources import controlled_resources
from vox_jot_speech.resources import validate


class ReadinessTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory(prefix='vox-jot-readiness-')
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()
        self.spec = ENGINE_BY_IDENTITY[('kokoro', 'kokoro-82m-v1.0')]
        self.binding = ModelBinding(self.spec.provider_id, self.spec.model_id, self.root, self.root, "observed:test")
        for name in self.spec.layout['required_files']:
            path = self.root / self.spec.layout['checkpoint_dirs'][0] / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b'structural fixture')
        self.host = WorkerHost(RuntimeConfig(self.root, self.root / 'state', None))
        process = mock.Mock()
        process.poll.return_value = None
        process.stdin = process.stdout = None
        self.worker = WorkerProcess(process, threading.Lock(), self.host._worker_key(self.spec), binding=self.binding)
        self.host._workers[self.worker.engine] = self.worker

    def test_environment_and_voice_listing_cannot_establish_tensor_readiness(self):
        with mock.patch.object(self.host.environments, 'prepare', side_effect=AssertionError('catalog imported a dependency')):
            self.assertEqual(self.host.model_status(self.spec, self.binding)[0], 'installed')
            with mock.patch.object(self.host, '_send', return_value={'ok': True, 'voices': []}):
                self.host.list_voices(self.spec, self.binding, Job(self.binding))
            self.assertEqual(self.host.model_status(self.spec, self.binding)[0], 'installed')

    def test_warm_ack_failure_retry_crash_and_cached_ready(self):
        with mock.patch.object(self.host, '_send', side_effect=RuntimeError('load failed')):
            with self.assertRaisesRegex(RuntimeError, 'load failed'):
                self.host.warm_model(self.spec, self.binding)
        self.assertEqual(self.host.model_status(self.spec, self.binding)[0], 'failed')
        with mock.patch.object(self.host, '_send', return_value={'ok': True, 'resources': controlled_resources('kokoro')}) as send:
            self.host.warm_model(self.spec, self.binding)
            self.assertEqual(self.host.model_status(self.spec, self.binding), ('ready', [], False))
            self.host.warm_model(self.spec, self.binding)
            send.assert_called_once()
        self.worker.process.poll.return_value = 1
        self.assertEqual(self.host.model_status(self.spec, self.binding)[0], 'failed')

    def test_stop_during_warm_cannot_publish_ready_or_return_success(self):
        def stopped(*args, **kwargs):
            self.host.stop()
            return {'ok': True, 'resources': controlled_resources('kokoro')}
        with mock.patch.object(self.host, '_send', side_effect=stopped), self.assertRaisesRegex(RuntimeError, 'cancelled'):
            self.host.warm_model(self.spec, self.binding)
        self.assertEqual(self.host.model_status(self.spec, self.binding)[0], 'installed')
        with self.assertRaisesRegex(RuntimeError, 'stopped'):
            self.host.warm_model(self.spec, self.binding)

    def test_store_rebind_refuses_busy_old_worker_without_losing_old_state(self):
        self.worker.resources = validate('kokoro', controlled_resources('kokoro'))
        self.host._model_states[self.worker.engine] = ('ready', True, self.worker.process, self.binding)
        replacement_root = self.root / 'new store'
        replacement_root.mkdir(exist_ok=True)
        for name in self.spec.layout['required_files']:
            path = replacement_root / self.spec.layout['checkpoint_dirs'][0] / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b'replacement fixture')
        replacement = replace(self.binding, model_path=replacement_root, model_root=replacement_root, model_generation='observed:replacement')
        self.worker.lock.acquire()
        try:
            with self.assertRaisesRegex(RuntimeError, 'still in use'):
                self.host.warm_model(self.spec, replacement)
            self.assertEqual(self.host.model_status(self.spec, self.binding), ('ready', [], True))
        finally:
            self.worker.lock.release()
        with mock.patch.object(self.host, 'prepare', return_value=ControlledEnvironment('/app/python')), mock.patch('vox_jot_speech.worker_host.subprocess.Popen') as spawn:
            spawn.return_value.poll.return_value = None
            spawn.return_value.stdin = spawn.return_value.stdout = None
            with mock.patch.object(self.host, '_send', return_value={'ok': True, 'resources': controlled_resources('kokoro')}):
                self.host.warm_model(self.spec, replacement)
            self.assertEqual(self.host.bound_model_binding(self.spec), replacement)
            self.assertEqual(self.host.model_status(self.spec, replacement)[0], 'ready')
            self.worker.process.terminate.assert_called_once()

    def test_concurrent_warm_requests_share_one_ack_and_expose_preparing(self):
        entered, release = threading.Event(), threading.Event()
        errors = []
        def send(*args, **kwargs):
            entered.set()
            self.assertTrue(release.wait(5))
            return {'ok': True, 'resources': controlled_resources('kokoro')}
        def warm():
            try:
                self.host.warm_model(self.spec, self.binding)
            except Exception as error:
                errors.append(error)
        with mock.patch.object(self.host, '_send', side_effect=send) as send_mock:
            first, second = threading.Thread(target=warm), threading.Thread(target=warm)
            first.start()
            self.assertTrue(entered.wait(5))
            self.assertEqual(self.host.model_status(self.spec, self.binding)[0], 'preparing')
            second.start()
            release.set()
            first.join(5)
            second.join(5)
            self.assertFalse(first.is_alive() or second.is_alive())
            self.assertEqual(errors, [])
            send_mock.assert_called_once()
            self.assertEqual(self.host.model_status(self.spec, self.binding)[0], 'ready')

    def test_conversion_alone_does_not_establish_tts_ready(self):
        spec = ENGINE_BY_IDENTITY[('chatterbox', 'chatterbox')]
        binding = replace(self.binding, provider_id=spec.provider_id, model_id=spec.model_id)
        worker = WorkerProcess(self.worker.process, threading.Lock(), self.host._worker_key(spec), binding=binding)
        self.host._workers[worker.engine] = worker
        with mock.patch.object(self.host, '_send', return_value={'ok': True, 'resources': controlled_resources('chatterbox', 'conversion')}):
            self.host._execute_model(spec, binding, 'convert_voice')
        self.assertEqual(self.host.model_status(spec, binding)[0], 'installed')

    def test_explicit_bad_pair_cannot_fall_back_to_a_selected_model(self):
        with mock.patch.object(runtime_app, 'discover_model', side_effect=AssertionError('invalid pair reached model discovery')):
            response = authenticated_client().post('/v1/audio/speech', json={'job_revision': 1, 'input': 'hello', 'model_binding': model_binding_payload(self.spec, self.root), 'extra_controls': {'provider_id': 'openvoice', 'model_id': 'kokoro'}})
        self.assertEqual(response.status_code, 400)

    def test_bound_ready_prepare_does_not_probe_files_or_import_dependencies(self):
        self.worker.resources = validate('kokoro', controlled_resources('kokoro'))
        self.host._model_states[self.worker.engine] = ('ready', False, self.worker.process, self.binding)
        with mock.patch.object(runtime_app, 'host', self.host), mock.patch.object(runtime_app, 'payload_root', side_effect=AssertionError('warm request probed files')):
            response = authenticated_client().post('/listen/prepare', json=model_binding_payload(self.spec, self.root))
        self.assertEqual(response.status_code, 200)

    def test_stop_during_dependency_preparation_prevents_a_late_worker_spawn(self):
        self.host._workers.clear()
        entered, release = threading.Event(), threading.Event()
        errors = []
        def prepare(*args):
            entered.set()
            self.assertTrue(release.wait(5))
            return ControlledEnvironment('/app/python')
        def warm():
            try:
                self.host.warm_model(self.spec, self.binding)
            except Exception as error:
                errors.append(str(error))
        with mock.patch.object(self.host, 'prepare', side_effect=prepare), mock.patch('vox_jot_speech.worker_host.subprocess.Popen') as spawn:
            pending = threading.Thread(target=warm)
            pending.start()
            self.assertTrue(entered.wait(5))
            stopping = threading.Thread(target=self.host.stop)
            stopping.start()
            # stop marks the generation closed before waiting for cold setup.
            for _ in range(1000):
                if self.host._closed:
                    break
                threading.Event().wait(0.001)
            self.assertTrue(self.host._closed)
            release.set()
            pending.join(5)
            stopping.join(5)
            self.assertFalse(pending.is_alive() or stopping.is_alive())
            spawn.assert_not_called()
            self.assertTrue(any('stopped' in error or 'cancelled' in error for error in errors))
            self.assertFalse(self.host._model_states)

    def test_a_busy_voice_inventory_cannot_leave_a_new_store_permanently_preparing(self):
        replacement_root = self.root / 'new store'
        replacement_root.mkdir(exist_ok=True)
        for name in self.spec.layout['required_files']:
            path = replacement_root / self.spec.layout['checkpoint_dirs'][0] / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b'structural replacement fixture')
        replacement = replace(self.binding, model_path=replacement_root, model_root=replacement_root, model_generation='observed:replacement')
        self.worker.lock.acquire()
        try:
            with self.assertRaisesRegex(RuntimeError, 'still in use'):
                self.host.warm_model(self.spec, replacement)
            self.assertEqual(self.host.model_status(self.spec, replacement)[0], 'failed')
        finally:
            self.worker.lock.release()

    def test_crashed_worker_streams_close_before_a_replacement_is_prepared(self):
        import io
        self.worker.process.stdin, self.worker.process.stdout = io.StringIO(), io.StringIO()
        self.worker.process.poll.return_value = 1
        with mock.patch.object(self.host, 'prepare', side_effect=RuntimeError('retry dependency setup failed')):
            with self.assertRaisesRegex(RuntimeError, 'retry dependency setup failed'):
                self.host.warm_model(self.spec, self.binding)
        self.assertTrue(self.worker.process.stdin.closed)
        self.assertTrue(self.worker.process.stdout.closed)
        self.assertNotIn(self.worker.engine, self.host._workers)
        self.assertEqual(self.host.model_status(self.spec, self.binding)[0], 'failed')

    def test_prepare_endpoint_requires_a_worker_ack_before_ready(self):
        request = model_binding_payload(self.spec, self.root)
        with mock.patch.object(runtime_app, 'host', self.host):
            checkpoint = self.root / self.spec.layout['checkpoint_dirs'][0]
            for name in self.spec.layout['required_files']:
                path = checkpoint / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(b'structural fixture only')
            with mock.patch.object(self.host, '_send', side_effect=RuntimeError('tensor load rejected')):
                response = authenticated_client().post('/listen/prepare', json=request)
            self.assertEqual(response.status_code, 500)
            self.assertIn('tensor load rejected', response.json()['detail'])
            self.assertEqual(self.host.model_status(self.spec, self.binding)[0], 'failed')
            with mock.patch.object(self.host, '_send', return_value={'ok': True, 'resources': controlled_resources('kokoro')}):
                request["preparation_revision"] += 1
                self.assertEqual(authenticated_client().post('/listen/prepare', json=request).status_code, 200)
            self.assertEqual(self.host.model_status(self.spec, self.binding)[0], 'ready')
