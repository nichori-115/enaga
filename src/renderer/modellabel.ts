/** Which of the current speech models a file is; null for an older model or none. */
export function asrModelSize(modelPath: string | null | undefined): 'standard' | 'nano' | null {
  if (!modelPath || /03-2026/i.test(modelPath)) return null;
  return /nano/i.test(modelPath.split(/[\\/]/).pop()!) ? 'nano' : 'standard';
}

// Footer name of the speech model in use, from its file name, so an old model is visible at a glance.
export function asrModelLabel(modelPath: string | null | undefined): string {
  const name = (modelPath ?? '').split(/[\\/]/).pop() ?? '';
  if (/03-2026/i.test(name)) return 'Cohere Transcribe 03-2026（旧モデル）';
  const v2 = /transcribe-2(\.0)?\b|transcribe-2\.0/i.test(name);
  const nano = /nano/i.test(name);
  if (v2) return `Cohere Transcribe 2${nano ? ' Nano' : ''}`;
  return `Cohere Transcribe${nano ? ' Nano' : ''}`;
}
