import test from 'node:test';
import assert from 'node:assert/strict';
import {
  base64ToF32,
  base64ToU8,
  ensureApi,
  f32ToBase64,
  u8ToBase64,
} from '../dist/renderer/bridge.js';

test('f32ToBase64 and base64ToF32 round-trip subarrays and buffers larger than 32 KB', () => {
  // Backing buffer with offset + length > 32768 bytes (crosses 0x8000 chunk boundary in u8ToBase64)
  const backing = new Float32Array(12000);
  for (let i = 0; i < backing.length; i++) backing[i] = Math.sin(i * 0.01);
  const sub = backing.subarray(13, 10500);

  const b64 = f32ToBase64(sub);
  const out = base64ToF32(b64);
  assert.equal(out.length, sub.length);
  for (let i = 0; i < sub.length; i++) {
    assert.equal(out[i], sub[i]);
  }

  const rawBytes = new Uint8Array([0, 1, 2, 253, 254, 255]);
  assert.deepEqual(base64ToU8(u8ToBase64(rawBytes)), rawBytes);
});

test('ensureApi maps Tauri commands and cleans up event subscriptions including early disposal', async () => {
  const prevWin = globalThis.window;
  const prevNav = globalThis.navigator;
  try {
    const invoked = [];
    const listeners = new Map();
    const pendingListens = [];
    let dragHandler = null;
    let dragUnlistened = 0;

    Object.defineProperty(globalThis, 'navigator', {
      value: { userAgent: 'Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0)' },
      configurable: true,
    });

    globalThis.window = {
      __TAURI__: {
        core: {
          async invoke(cmd, args) {
            invoked.push([cmd, args]);
            if (cmd === 'get_platform') return 'darwin';
            if (cmd === 'rec_translate') throw 'モデルを読み込めません'; // Tauri rejects with a string
            if (cmd === 'rec_read_audio') return u8ToBase64(new Uint8Array([9, 8, 7]));
            if (cmd === 'rec_decode_audio') return f32ToBase64(new Float32Array([0.25, -0.5]));
            return { ok: true };
          },
        },
        event: {
          listen(name, handler) {
            if (name === 'audio:ended') {
              // Simulate delayed registration to test early disposal before promise resolves
              return new Promise((resolve) => {
                pendingListens.push(() => {
                  let un = 0;
                  listeners.set(name, handler);
                  resolve(() => {
                    un++;
                    listeners.delete(name);
                    listeners.set(`${name}:un`, un);
                  });
                });
              });
            }
            listeners.set(name, handler);
            return Promise.resolve(() => {
              listeners.delete(name);
            });
          },
        },
        webview: {
          getCurrentWebview() {
            return {
              onDragDropEvent(fn) {
                dragHandler = fn;
                return Promise.resolve(() => {
                  dragUnlistened++;
                  dragHandler = null;
                });
              },
            };
          },
        },
      },
    };

    const api = ensureApi();
    assert.equal(api.platform, 'darwin');
    assert.equal(ensureApi(), api, 'returns cached window.api on subsequent calls');

    // Audio PCM listener delivers decoded Float32Array and unsubscribes cleanly
    const received = [];
    const unsubPcm = api.onAudioPcm((pcm, raw, clock) => {
      received.push({ pcm: [...pcm], raw: [...raw], clock });
    });
    await Promise.resolve();
    const cleanB64 = f32ToBase64(new Float32Array([0.5, -0.25]));
    const rawB64 = f32ToBase64(new Float32Array([0.75, -0.5]));
    listeners.get('audio:pcm')({ payload: [cleanB64, rawB64, 16000] });
    assert.deepEqual(received, [{ pcm: [0.5, -0.25], raw: [0.75, -0.5], clock: 16000 }]);

    unsubPcm();
    assert.equal(listeners.has('audio:pcm'), false);

    // Early unsubscribe before Tauri listen() resolves must immediately call unlisten once resolved
    let endedCount = 0;
    const unsubEnd = api.onAudioEnded(() => {
      endedCount++;
    });
    unsubEnd();
    assert.equal(pendingListens.length, 1);
    pendingListens[0]();
    await new Promise((r) => setTimeout(r, 0));
    assert.equal(listeners.get('audio:ended:un'), 1);
    assert.equal(endedCount, 0);

    // File drag-and-drop bridge & cleanup
    const drops = [];
    const unsubDrop = api.onFileDrop((kind, paths) => drops.push([kind, paths]));
    await Promise.resolve();
    dragHandler({ payload: { type: 'enter' } });
    dragHandler({ payload: { type: 'drop', paths: ['/tmp/a.wav'] } });
    dragHandler({ payload: { type: 'leave' } });
    assert.deepEqual(drops, [
      ['hover', []],
      ['drop', ['/tmp/a.wav']],
      ['cancel', []],
    ]);
    unsubDrop();
    assert.equal(dragUnlistened, 1);

    // Base64 audio read/decode commands
    assert.deepEqual(await api.readAudio('r1'), new Uint8Array([9, 8, 7]));
    assert.deepEqual([...(await api.decodeAudioMono16k('r1'))], [0.25, -0.5]);
    await api.saveMinutes('r1', '# x', null);
    assert.deepEqual(invoked.at(-1), ['rec_save_minutes', { id: 'r1', text: '# x', base: null }]);
    await api.setSettings({ language: 'en' });
    await assert.rejects(api.translateRecording('r1'), { message: 'モデルを読み込めません' });
    assert.ok(invoked.some(([cmd, args]) => cmd === 'settings_set' && args.patch.language === 'en'));
  } finally {
    globalThis.window = prevWin;
    if (prevNav === undefined) delete globalThis.navigator;
    else Object.defineProperty(globalThis, 'navigator', { value: prevNav, configurable: true });
  }
});
