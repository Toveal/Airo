import { afterAll, beforeEach, expect, mock, spyOn, test } from 'bun:test';

const errorLog = spyOn(console, 'error').mockImplementation(() => {});
afterAll(() => errorLog.mockRestore());

const calls = [];
let downloadFails = false;
let installFails = false;
let prepareFails = false;

mock.module('@tauri-apps/api/core', () => ({
  invoke: async (command) => {
    calls.push(command);
    if (command === 'prepare_update' && prepareFails) throw new Error('restore failed');
  },
}));
mock.module('@tauri-apps/plugin-process', () => ({ relaunch: async () => { calls.push('relaunch'); } }));
mock.module('@tauri-apps/plugin-updater', () => ({
  check: async () => ({
    version: '0.2.0',
    download: async () => {
      calls.push('download');
      if (downloadFails) throw new Error('offline');
    },
    install: async () => {
      calls.push('install');
      if (installFails) throw new Error('installer failed');
    },
  }),
}));

const { useUpdater } = await import('./useUpdater.js');
const updater = useUpdater();
await updater.checkForUpdates();

beforeEach(() => {
  calls.length = 0;
  downloadFails = false;
  installFails = false;
  prepareFails = false;
  updater.state.value = 'available';
});

test('downloads before restoring colors, then installs and restarts', async () => {
  await updater.downloadAndInstall();
  expect(calls).toEqual(['download', 'prepare_update', 'install', 'relaunch']);
});

test('a failed download leaves running colors untouched', async () => {
  downloadFails = true;
  await updater.downloadAndInstall();
  expect(calls).toEqual(['download']);
  expect(updater.state.value).toBe('error');
});

test('does not run an installer if original colors could not be restored', async () => {
  prepareFails = true;
  await updater.downloadAndInstall();
  expect(calls).toEqual(['download', 'prepare_update']);
  expect(updater.state.value).toBe('error');
});

test('reenables tracking when the installer fails after preparation', async () => {
  installFails = true;
  await updater.downloadAndInstall();
  expect(calls).toEqual(['download', 'prepare_update', 'install', 'cancel_update']);
  expect(updater.state.value).toBe('error');
});

test('ignores a second request during an update', async () => {
  await Promise.all([updater.downloadAndInstall(), updater.downloadAndInstall()]);
  expect(calls.filter((call) => call === 'download')).toHaveLength(1);
});
