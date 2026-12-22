import test from 'ava';
import delay from 'delay';
import {ExportStatus, Format} from '../main/common/types';
import {mockImport} from './helpers/mocks';

mockImport('../common/analytics', 'analytics');
mockImport('../common/settings', 'settings');
mockImport('../../common/settings', 'settings');
mockImport('./sentry', 'sentry');
mockImport('./plugins/service-context', 'service-context');
mockImport('../plugins/service-context', 'service-context');
mockImport('../plugins', 'plugins');
mockImport('./plugins', 'plugins');
mockImport('./plugins/built-in/save-file-plugin', 'plugins');
import Export from '../main/export';

test('a late share action cannot complete a canceled export', async t => {
  let finish!: () => void;
  const pending = new Promise<void>(resolve => {
    finish = resolve;
  });
  const job = new Export(
    {title: 'Clip', generatePreviewImage() {}} as any,
    Format.mp4,
    {width: 100, height: 100, fps: 30, startTime: 0, endTime: 1, shouldMute: true, shouldCrop: false},
    {plugin: {} as any, service: {action: async () => pending} as any, extras: {}}
  );
  const started = job.start();
  job.cancel();
  finish();
  await started;
  await delay(0);
  t.is(job.status, ExportStatus.canceled);
  job.retry();
  await delay(0);
  t.is(job.status, ExportStatus.completed);
});
