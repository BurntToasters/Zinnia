let iconRefreshHook: (() => void) | null = null;

export function registerIconRefreshHook(hook: () => void): void {
  iconRefreshHook = hook;
}

export function triggerIconRefresh(): void {
  iconRefreshHook?.();
}

export type BasicHooks = {
  onRenderInputs: () => void;
  /** Work behind a dialog only locks Basic, which still shows its last result. */
  onSetRunning: (active: boolean, isBehindDialog: boolean) => void;
  onSetStatus: (text: string, errorDetail?: string) => void;
  /** The files chosen in Browse are being extracted now. */
  onExtractSelected: (destination: string) => void;
};
let basicHooks: BasicHooks | null = null;

export function registerBasicHooks(hooks: BasicHooks): void {
  basicHooks = hooks;
}

export function getBasicHooks(): BasicHooks | null {
  return basicHooks;
}
