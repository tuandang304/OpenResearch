/// <reference types="vite/client" />

interface Window {
  __ORX_MEDIA_DISABLED__?: boolean;
  /** wry's channel to the desktop app; absent in a browser. */
  ipc?: { postMessage(message: string): void };
  /** public/update-overlay.js, which index.html loads before the app. */
  orxUpdateOverlay?: {
    begin(record: { from: string; to: string; title: string; body: string }): void;
    pending(): { from: string; to: string; title: string; body: string } | null;
    show(state: { title: string; body: string; busy: boolean }, fade?: boolean): HTMLElement;
    actions(): HTMLElement | null;
    details(): HTMLElement | null;
    end(): void;
    captions(names: { minimize: string; maximize: string; restore: string; close: string }): void;
  };
}

/** Non-base locale messages, split out of the entry chunk by paraglideLocaleSplit.ts. */
declare module "virtual:paraglide-locales" {
  /** Resolves once `locale`'s messages are loaded; until then `m.*()` falls back to the base locale. */
  export function loadLocaleMessages(locale: string): Promise<void>;
}
