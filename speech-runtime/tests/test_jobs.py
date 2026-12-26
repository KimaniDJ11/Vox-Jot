from test_environments import ControlledEnvironment
"""Prepared-job behavior with actual child processes and decodable fixture audio.

No model/dependency downloads or tensor/provider benchmark claims.
"""
import asyncio
from concurrent.futures import ThreadPoolExecutor
from dataclasses import replace
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest import mock
import wave

from vox_jot_speech.binding import ModelBinding
from vox_jot_speech.config import ENGINE_BY_IDENTITY, ENGINE_SPECS, RuntimeConfig
from vox_jot_speech.jobs import Jobs
from vox_jot_speech.preparation import Preparation, PreparationCancelled
from vox_jot_speech.worker_host import WorkerHost, WorkerProcess
from test_profile_requests import authenticated_client, model_binding_payload, runtime_app


ENGINE = r'''
import json, math, struct, subprocess, sys, time, wave
from vox_jot_speech.config import WORKER_RESOURCE_CONTRACT
reported = False
requirements = WORKER_RESOURCE_CONTRACT['providers'][sys.argv[2]]
resources = {'schema_version':1,'revision':1,'components':[{'component':name,'backend':'cpu','device_index':None,'evidence':requirements['evidence']} for name in requirements['tts']]}
from pathlib import Path
root = Path(sys.argv[1])
for line in sys.stdin:
    request = json.loads(line)
    text = request.get('payload',{}).get('text','')
    if request['action'] == 'list_voices':
        if (root/'inventory-block').exists():
            text = 'block'
        else:
            print(json.dumps({'ok':True,'voices':[{'id':'fixture','label':'Fixture','locale':'en','installed':True,'available':True}]}),flush=True)
            continue
    if text == 'block':
        helper=subprocess.Popen([sys.executable,'-c','import time;time.sleep(60)'])
        (root/'helper.json').write_text(json.dumps({'pid':helper.pid}))
        (root/'started').touch()
        time.sleep(60)
    if text == 'fail':
        print(json.dumps({'ok':False,'error':'controlled provider failure'}),flush=True)
        continue
    output = root/'result.wav'
    with wave.open(str(output),'wb') as wav:
        wav.setnchannels(1); wav.setsampwidth(2); wav.setframerate(24000)
        wav.writeframes(b''.join(struct.pack('<h',int(1000*math.sin(i/10))) for i in range(2400)))
    update = {'resources':resources} if not reported else {}
    if text == 'bad-resource':
        update = {'resources':{**resources,'revision':2,'components':[{'component':name,'backend':'meta','device_index':None,'evidence':requirements['evidence']} for name in requirements['tts']]}}
    print(json.dumps({'ok':True,'output_path':str(output),**update}),flush=True)
    reported = True
'''


class JobsTest(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='vox-jot-job-')
        self.root = Path(self.temp.name).resolve()
        self.spec = ENGINE_BY_IDENTITY[('vibevoice','vibevoice-realtime-0-5b')]
        self.binding = ModelBinding(self.spec.provider_id,self.spec.model_id,self.root,self.root,'observed:fixture')
        self.host = WorkerHost(RuntimeConfig(self.root,self.root/'state',None))
        self.worker = self.spawn_worker()

    def spawn_worker(self):
        script = 'from vox_jot_speech.worker_tree import supervise; import sys; code=sys.argv[1]; sys.argv=["fixture",sys.argv[2],sys.argv[3]]; supervise(lambda:exec(code,{"__name__":"__main__"}),sys.argv[1]+"/fixture.log")'
        process = subprocess.Popen([sys.executable,'-c',script,ENGINE,str(self.root),self.spec.provider_id],cwd=Path('src-tauri/resources/python').resolve(),env={**self.host._child_env(),'PYTHONDONTWRITEBYTECODE':'1'},stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True,start_new_session=os.name!='nt',creationflags=subprocess.CREATE_NEW_PROCESS_GROUP if os.name=='nt' else 0)
        worker = WorkerProcess(process,threading.Lock(),self.host._worker_key(self.spec),stderr_path=self.root/"fixture.log",binding=self.binding)
        self.host._workers[worker.engine] = worker
        return worker

    async def asyncTearDown(self):
        await asyncio.to_thread(self.host.stop)
        self.temp.cleanup()

    async def observed(self, predicate, timeout=3):
        async def wait():
            while not predicate():
                await asyncio.sleep(0.002)
        await asyncio.wait_for(wait(),timeout)

    async def close(self, revision):
        job = self.host.jobs.close_now(revision)
        await self.observed(lambda:self.host.jobs.drained(revision,job))

    async def chunk(self, revision, text='fixture'):
        return await self.host.jobs.execute(revision,self.binding,lambda job:self.host.synthesize(self.spec,self.binding,{'text':text},job))

    async def test_two_chunks_keep_one_graph_across_playback_gap_and_block_retirement(self):
        pid = self.worker.process.pid
        audio = await self.chunk(1)
        with wave.open(io.BytesIO(audio)) as wav:
            self.assertEqual(wav.getframerate(),24000)
            self.assertEqual(wav.getnframes(),2400)
        self.assertIsNone(self.host.jobs._jobs[1].future,'Job retained its previous WAV result')
        self.host.expire_idle(0)
        self.host.expire_idle(31)
        self.assertIsNone(self.worker.process.poll())
        with self.assertRaisesRegex(RuntimeError,'job still owns'):
            self.host.model_access(self.spec,self.root,1,'retire')
        newer = replace(self.binding,model_generation='observed:replacement')
        with self.assertRaisesRegex(RuntimeError,'job still owns'):
            self.host.ensure_worker(self.spec,newer)
        self.assertEqual(await self.chunk(1),audio)
        self.assertEqual(self.worker.process.pid,pid)
        await self.close(1)
        self.host.expire_idle(32)
        self.host.expire_idle(63)
        self.assertIsNotNone(self.worker.process.poll())

    async def test_every_canonical_model_keeps_its_graph_until_the_job_drains(self):
        self.host._drop_worker(self.worker)
        for revision, spec in enumerate(ENGINE_SPECS, 1):
            with self.subTest(provider=spec.provider_id, model=spec.model_id):
                self.spec = spec
                self.binding = ModelBinding(spec.provider_id, spec.model_id, self.root, self.root, 'observed:fixture')
                self.worker = self.spawn_worker()
                pid = self.worker.process.pid
                audio = await self.chunk(revision)
                with wave.open(io.BytesIO(audio)) as wav:
                    self.assertEqual((wav.getframerate(), wav.getnframes()), (24000, 2400))
                maintenance_gate = mock.Mock()
                maintenance_gate.acquire.side_effect = AssertionError('active job joined maintenance admission')
                with mock.patch.dict(self.host._model_locks, {self.worker.engine: maintenance_gate}):
                    self.host.expire_idle(0)
                    self.host.expire_idle(3600)
                self.assertIsNone(self.worker.process.poll())
                self.assertEqual(await self.chunk(revision), audio)
                self.assertEqual(self.worker.process.pid, pid)
                # Closing admission does not release a poisoned or uncertain
                # graph. Only exact drain can let idle retirement proceed.
                job = self.host.jobs.close_now(revision)
                job.uncertain = True
                self.host.expire_idle(7200)
                self.assertIsNone(self.worker.process.poll())
                job.uncertain = False
                self.assertTrue(self.host.jobs.drained(revision, job))
                self.host.expire_idle(7201)
                self.host.expire_idle(7231)
                self.assertIsNotNone(self.worker.process.poll())
                self.assertTrue(self.worker.process.stdin.closed and self.worker.process.stdout.closed)
                self.assertEqual(self.host.model_status(spec, self.binding)[0], 'installed')

    async def test_closed_job_cannot_arrive_late_reopen_or_change_generation(self):
        await self.chunk(1)
        with self.assertRaisesRegex(RuntimeError,'generation'):
            self.host.jobs.execute(1,replace(self.binding,model_generation='changed'),lambda job:None)
        await self.close(1)
        self.assertIsNone(self.host.jobs.close_now(2))
        for revision in (1,2):
            with self.assertRaisesRegex(RuntimeError,'closed'):
                await self.chunk(revision)
        await self.chunk(3)
        await self.close(3)

    async def test_invalid_graph_update_reaps_actual_worker_before_failed_job_drain(self):
        await self.chunk(1)
        worker_id = self.worker.worker_id
        with self.assertRaisesRegex(RuntimeError, 'loaded component resources'):
            await self.chunk(1, 'bad-resource')
        self.assertTrue(self.worker.retired)
        self.assertIsNotNone(self.worker.process.poll())
        self.assertTrue(self.worker.process.stdin.closed and self.worker.process.stdout.closed)
        self.assertNotIn(self.worker.engine, self.host._workers)
        await self.close(1)
        with self.assertRaisesRegex(RuntimeError, 'closed'):
            await self.chunk(1)
        self.assertEqual(self.worker.worker_id, worker_id)

    async def test_abandoned_running_waiter_keeps_claim_until_actual_worker_reap(self):
        pending = asyncio.ensure_future(self.host.jobs.execute(1,self.binding,lambda job:self.host.synthesize(self.spec,self.binding,{'text':'block'},job)))
        await self.observed((self.root/'started').exists)
        pending.cancel()
        with self.assertRaises(asyncio.CancelledError):
            await pending
        self.assertTrue(self.host.jobs.claimed(self.binding))
        self.assertIsNone(self.worker.process.poll())
        await self.close(1)
        self.assertIsNotNone(self.worker.process.poll())
        self.assertTrue(self.worker.process.stdin.closed and self.worker.process.stdout.closed)
        self.assertFalse(self.host.jobs.claimed(self.binding))

    async def test_queued_cancellation_never_runs_and_does_not_cancel_another_job(self):
        self.host.jobs._executor.shutdown()
        self.host.jobs._executor = ThreadPoolExecutor(max_workers=1)
        release,entered = threading.Event(),threading.Event()
        def block(job):
            entered.set(); release.wait(3); return 'first'
        pending = self.host.jobs.execute(1,self.binding,block)
        await self.observed(entered.is_set)
        called=[]
        queued = self.host.jobs.execute(2,self.binding,lambda job:called.append(True))
        await self.close(2)
        with self.assertRaises(asyncio.CancelledError):
            await queued
        self.assertEqual(called,[])
        self.assertTrue(self.host.jobs.claimed(self.binding))
        release.set()
        self.assertEqual(await pending,'first')
        await self.close(1)

    async def test_queue_claim_precedes_worker_creation_and_excludes_model_mutation(self):
        self.host._drop_worker(self.worker)
        release,entered=threading.Event(),threading.Event()
        def block(job):
            entered.set(); release.wait(3)
        pending=self.host.jobs.execute(1,self.binding,block)
        await self.observed(entered.is_set)
        with self.assertRaisesRegex(RuntimeError,'job still owns'):
            self.host.model_access(self.spec,self.root,1,'retire')
        release.set(); await pending; await self.close(1)

    async def test_provider_failure_closes_graph_and_only_a_new_job_can_retry(self):
        with self.assertRaisesRegex(RuntimeError,'controlled provider'):
            await self.chunk(1,'fail')
        self.assertIsNotNone(self.worker.process.poll())
        with self.assertRaisesRegex(RuntimeError,'reopen'):
            await self.chunk(1)
        await self.close(1)
        self.worker=self.spawn_worker()
        await self.chunk(2)
        await self.close(2)

    async def test_crashed_or_replaced_worker_cannot_be_silently_adopted_by_old_job(self):
        await self.chunk(1)
        self.host._drop_worker(self.worker)
        self.worker=self.spawn_worker()
        with self.assertRaisesRegex(RuntimeError,'graph stopped'):
            await self.chunk(1)
        await self.close(1)
        await self.chunk(2)
        await self.close(2)

    async def test_failed_process_drain_never_acknowledges_or_releases_claim(self):
        original=self.host._drop_worker
        with mock.patch.object(self.host,'_drop_worker',side_effect=RuntimeError('controlled unreaped worker')):
            pending=self.host.jobs.execute(1,self.binding,lambda job:self.host.synthesize(self.spec,self.binding,{'text':'block'},job))
            await self.observed((self.root/'started').exists)
            job=self.host.jobs.close_now(1)
            with self.assertRaisesRegex(RuntimeError,'unreaped'):
                await pending
            with self.assertRaisesRegex(RuntimeError,'did not prove'):
                self.host.jobs.drained(1,job)
            self.assertTrue(self.host.jobs.claimed(self.binding))
        original(self.worker)
        self.assertTrue(self.host.jobs.drained(1,job))

    async def test_authenticated_api_returns_decodable_chunks_then_exact_drain_ack(self):
        body={'job_revision':1,'input':'fixture','model_binding':{**model_binding_payload(self.spec,self.root),'model_generation':self.binding.model_generation}}
        with mock.patch.object(runtime_app,'host',self.host):
            client=authenticated_client()
            for index in range(2):
                body["job_final"] = index == 1
                response=await asyncio.to_thread(client.post,'/v1/audio/speech',json=body)
                self.assertEqual(response.status_code,200,response.text[:300])
                with wave.open(io.BytesIO(response.content)) as wav:
                    self.assertEqual(wav.getnframes(),2400)
                self.assertEqual(response.headers.get("x-vox-jot-job-drained"), "1" if index == 1 else None)
            response=await asyncio.to_thread(client.post,'/listen/close-job',json={'job_revision':1})
            self.assertEqual(response.json(),{'status':'drained','job_revision':1})
            self.assertFalse(self.host.jobs.claimed(self.binding))
            response=await asyncio.to_thread(client.post,'/v1/audio/speech',json=body)
            self.assertNotEqual(response.status_code,200)

    async def test_exit_observer_setup_failure_reaps_child_before_failed_preparation_returns(self):
        self.host._drop_worker(self.worker)
        for name in self.spec.layout["required_files"]:
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text('structural fixture')
        operation = Preparation()
        created = []
        original = subprocess.Popen
        def launch(*args, **kwargs):
            process = original(*args, **kwargs)
            created.append(process)
            return process
        with mock.patch.object(self.host, 'prepare', return_value=ControlledEnvironment(sys.executable)), mock.patch('vox_jot_speech.worker_host.Liveness', side_effect=RuntimeError('controlled exit observer failure')), mock.patch('vox_jot_speech.worker_host.subprocess.Popen', side_effect=launch):
            with self.assertRaisesRegex(RuntimeError, 'exit observer'):
                self.host.ensure_worker(self.spec, self.binding, operation)
        self.assertEqual(len(created), 1)
        self.assertIsNotNone(created[0].returncode)
        self.assertTrue(created[0].stdin.closed and created[0].stdout.closed)
        self.assertFalse(operation.has_children())
        operation.finish()

    async def test_natural_worker_exit_is_observed_without_reaping_and_never_rebinds_job(self):
        await self.chunk(1)
        self.worker.process.terminate()
        await self.observed(lambda: not self.worker.running())
        if os.name != 'nt':
            self.assertIsNone(self.worker.process.returncode, 'Exit observation reaped the group leader')
        self.assertEqual(self.host.model_status(self.spec, self.binding)[0], 'failed')
        with self.assertRaisesRegex(RuntimeError, 'graph stopped'):
            await self.chunk(1)
        self.assertTrue(self.worker.retired)
        await self.close(1)

    async def test_warm_chunks_use_cached_nonreaping_liveness_and_no_model_probe(self):
        await self.chunk(1)
        with mock.patch.object(self.worker.process,'poll',side_effect=AssertionError('warm chunk reaped its group leader')), mock.patch.object(self.binding.__class__,'validate',side_effect=AssertionError('warm chunk probed model files')):
            await self.chunk(1)
            self.assertEqual(self.host.model_status(self.spec,self.binding)[0],'ready')
        await self.close(1)

    async def test_inventory_uses_exact_job_proof_and_never_claims_tensor_ready(self):
        params = {**model_binding_payload(self.spec, self.root), 'model_generation':self.binding.model_generation, 'job_revision':1}
        with mock.patch.object(runtime_app, 'host', self.host), mock.patch('asyncio.to_thread', side_effect=AssertionError('inventory used unowned default executor')):
            response = authenticated_client().get('/listen/voices', params=params)
            self.assertEqual(response.status_code, 200, response.text[:300])
            self.assertEqual(response.json()[0]['id'], 'fixture')
            self.assertEqual(response.headers.get('x-vox-jot-job-drained'), '1')
            self.assertFalse(self.host.jobs.claimed(self.binding))
            self.assertEqual(self.host.model_status(self.spec, self.binding)[0], 'installed')
            # A final job cannot be replayed, even for another control action.
            self.assertNotEqual(authenticated_client().get('/listen/voices', params=params).status_code, 200)
            params['job_revision'] = 2
            response = authenticated_client().get('/listen/voices', params=params)
            self.assertEqual(response.status_code, 200)
            self.assertEqual(response.headers.get('x-vox-jot-job-drained'), '2')

    async def test_abandoned_inventory_retains_claims_and_drains_worker_and_helper(self):
        (self.root/'inventory-block').touch()
        pending = self.host.jobs.execute(1, self.binding, lambda job:self.host.list_voices(self.spec, self.binding, job))
        await self.observed((self.root/'started').exists)
        self.assertTrue(self.host.jobs.claimed(self.binding))
        with self.assertRaisesRegex(RuntimeError, 'job still owns'):
            self.host.model_access(self.spec, self.root, 1, 'retire')
        # An unrelated admitted control job is not serialized behind this worker.
        other = replace(self.binding, model_id='independent-controlled-resource')
        self.assertEqual(await self.host.jobs.execute(2, other, lambda job:'independent'), 'independent')
        await self.close(2)
        pending.cancel()
        with self.assertRaises(asyncio.CancelledError):
            await pending
        self.assertTrue(self.host.jobs.claimed(self.binding))
        await self.close(1)
        self.assertTrue(self.worker.retired)
        self.assertFalse(self.host.jobs.claimed(self.binding))
        if os.name != 'nt':
            with self.assertRaises(ProcessLookupError):
                os.killpg(self.worker.process.pid, 0)

    async def test_inventory_cancel_before_late_get_never_starts_a_worker(self):
        self.host.jobs.close_now(1)
        params = {**model_binding_payload(self.spec, self.root), 'model_generation':self.binding.model_generation, 'job_revision':1}
        with mock.patch.object(runtime_app, 'host', self.host), mock.patch.object(self.host, 'ensure_worker', side_effect=AssertionError('late inventory started a worker')):
            client = authenticated_client()
            self.assertNotEqual(client.get('/listen/voices', params=params).status_code, 200)
            params.pop('job_revision')
            self.assertEqual(client.get('/listen/voices', params=params).status_code, 422)

    async def test_queued_inventory_cancel_leaves_active_worker_and_other_claim_untouched(self):
        await self.host.jobs.execute(1, self.binding, lambda job:None)
        self.worker.lock.acquire()
        try:
            with mock.patch.object(self.host, '_send', side_effect=AssertionError('cancelled queued inventory ran')):
                pending = self.host.jobs.execute(2, self.binding, lambda job:self.host.list_voices(self.spec, self.binding, job))
                await self.observed(lambda:self.host.model_status(self.spec, self.binding)[0] == 'preparing')
                job = self.host.jobs.close_now(2)
                with self.assertRaises(PreparationCancelled):
                    await pending
                self.assertTrue(self.host.jobs.drained(2, job))
            self.assertTrue(self.worker.running())
            self.assertFalse(self.worker.retired)
            self.assertTrue(self.host.jobs.claimed(self.binding))
        finally:
            self.worker.lock.release()
            await self.close(1)

    async def test_inventory_cold_dependency_child_cancellation_reaps_before_ack(self):
        self.host._drop_worker(self.worker)
        for name in self.spec.layout['required_files']:
            path = self.root/name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text('structural fixture')
        code = '''import json,os,subprocess,sys,time
from pathlib import Path
helper=subprocess.Popen([sys.executable,'-c','import time;time.sleep(60)'])
root=Path(sys.argv[1]);(root/'dependency.json').write_text(json.dumps({'group':os.getpgrp(),'helper':helper.pid}));(root/'dependency-started').touch();time.sleep(60)
'''
        def preparing(spec, model, operation):
            operation.run([sys.executable, '-c', code, str(self.root)], env=self.host._child_env())
            raise AssertionError('cancelled inventory resumed dependency setup')
        with mock.patch.object(self.host, 'prepare', side_effect=preparing):
            pending = self.host.jobs.execute(1, self.binding, lambda job:self.host.list_voices(self.spec, self.binding, job))
            await self.observed((self.root/'dependency-started').exists)
            group = json.loads((self.root/'dependency.json').read_text())['group']
            self.assertTrue(self.host.jobs.claimed(self.binding))
            job = self.host.jobs.close_now(1)
            with self.assertRaises(PreparationCancelled):
                await pending
            self.assertTrue(self.host.jobs.drained(1, job))
            self.assertFalse(self.host.jobs.claimed(self.binding))
            self.assertFalse(job.operation.has_children())
            if os.name != 'nt':
                with self.assertRaises(ProcessLookupError):
                    os.killpg(group, 0)

    async def test_bounded_jobs_compact_retirements_and_unreaped_children_fence_retry(self):
        for revision in range(1,65):
            await self.host.jobs.execute(revision,self.binding,lambda job:None)
        with self.assertRaisesRegex(RuntimeError,'busy'):
            self.host.jobs.execute(65,self.binding,lambda job:None)
        for revision in range(1,65):
            await self.close(revision)
        for revision in range(65,1065):
            self.host.jobs.close_now(revision)
        self.assertEqual(self.host.jobs._retired,[(1,1064)])
        await self.host.jobs.execute(1065,self.binding,lambda job:None)
        job=self.host.jobs._jobs[1065]
        child=object();job.operation._children.add(child)
        self.host.jobs.close_now(1065)
        with self.assertRaisesRegex(RuntimeError,'not drained'):
            self.host.jobs.drained(1065,job)
        self.assertTrue(self.host.jobs.provider_blocked(self.spec.provider_id))
        job.operation._children.remove(child)
        self.host.jobs.drained(1065,job)


class ParentClosureTest(unittest.TestCase):
    def test_buffered_request_is_not_consumed_and_later_eof_is_observed(self):
        from vox_jot_speech.worker_tree import parent_ended
        reader, writer = os.pipe()
        observer = os.dup(reader)
        ended = threading.Event()
        errors = []
        def watch():
            try:
                parent_ended(observer)
            except BaseException as error:
                errors.append(error)
            finally:
                ended.set()
        thread = threading.Thread(target=watch, daemon=True)
        try:
            os.write(writer, b"{}\n")
            thread.start()
            # Controlled reader scheduling only, never a product wait.
            time.sleep(0.02)
            self.assertFalse(ended.is_set())
            self.assertEqual(os.read(reader, 3), b"{}\n")
            os.close(writer)
            writer = None
            self.assertTrue(ended.wait(1), "Parent EOF missed after buffered request drain")
            thread.join(1)
            self.assertEqual(errors, [])
        finally:
            if writer is not None:
                os.close(writer)
            thread.join(1)
            os.close(observer)
            os.close(reader)


if __name__=='__main__':
    unittest.main()
