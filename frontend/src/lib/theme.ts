/**
 * Тема оформления INmeet: «Светлая» (по умолчанию), «Тёмная», «Как в системе».
 *
 * Тёмную тему попросили пользователи (16.12.2026: белый экран слепит, когда приложение открыто на большом экране);
 * по умолчанию приложение остаётся светлым. Выбор хранится в localStorage этого компьютера
 * (общий для всех окон приложения: главное окно, плашка записи, всплывающее окно встречи).
 *
 * Как применяется:
 *  - класс `.dark` на <html> - палитра в globals.css (токены --im-* и shadcn) + переназначение старых
 *    жёстких цветов Tailwind только для тёмной темы; светлая тема от этого не меняется;
 *  - заголовок окна (родной, macOS / Windows) - через setTheme окна Tauri;
 *  - первая отрисовка без белой вспышки - скрипт THEME_BOOT_SCRIPT в <head> (layout.tsx);
 *  - смена в настройках сразу видна во всех открытых окнах (событие storage).
 */

export type ThemePref = 'light' | 'dark' | 'system';
export type ResolvedTheme = 'light' | 'dark';

export const THEME_KEY = 'insapp_theme';
/** Событие в этом окне после смены темы (detail - выбор пользователя). */
export const THEME_EVENT = 'insapp-theme-change';

export function readThemePref(): ThemePref {
  try {
    const v = localStorage.getItem(THEME_KEY);
    return v === 'dark' || v === 'system' ? v : 'light';
  } catch {
    return 'light';
  }
}

/** Тема системы, какой её видит окно (для «Как в системе»). */
let systemTheme: ResolvedTheme | null = null;

function mediaDark(): boolean {
  try {
    return window.matchMedia('(prefers-color-scheme: dark)').matches;
  } catch {
    return false;
  }
}

export function resolveTheme(pref: ThemePref): ResolvedTheme {
  if (pref === 'system') return systemTheme ?? (mediaDark() ? 'dark' : 'light');
  return pref;
}

export function currentTheme(): ResolvedTheme {
  if (typeof document === 'undefined') return 'light';
  return document.documentElement.classList.contains('dark') ? 'dark' : 'light';
}

function applyClass(theme: ResolvedTheme) {
  const root = document.documentElement;
  root.classList.toggle('dark', theme === 'dark');
  root.dataset.theme = theme;
}

type TauriWindow = {
  setTheme: (t: 'light' | 'dark' | null) => Promise<void>;
  theme: () => Promise<'light' | 'dark' | null>;
  onThemeChanged: (cb: (e: { payload: 'light' | 'dark' }) => void) => Promise<() => void>;
};

async function tauriWindow(): Promise<TauriWindow | null> {
  try {
    if (!(window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__) return null;
    const mod = await import('@tauri-apps/api/window');
    return mod.getCurrentWindow() as unknown as TauriWindow;
  } catch {
    return null;
  }
}

/** Родной заголовок окна в цвет темы; для «Как в системе» - следить за системой. */
async function syncNative(pref: ThemePref) {
  const win = await tauriWindow();
  if (!win) return;
  try {
    await win.setTheme(pref === 'system' ? null : pref);
    if (pref === 'system') {
      const t = await win.theme();
      if (t === 'light' || t === 'dark') {
        systemTheme = t;
        if (readThemePref() === 'system') applyClass(t);
      }
    }
  } catch (e) {
    console.warn('[insapp-meet] тема: не удалось применить к окну', e);
  }
}

/** Применить выбор в этом окне (класс + заголовок окна). */
export function applyThemePref(pref: ThemePref) {
  if (typeof document === 'undefined') return;
  applyClass(resolveTheme(pref));
  void syncNative(pref);
}

/** Сохранить выбор пользователя и применить во всех окнах. */
export function setThemePref(pref: ThemePref) {
  try {
    localStorage.setItem(THEME_KEY, pref);
  } catch {
    /* localStorage может быть недоступен - применим хотя бы в этом окне */
  }
  applyThemePref(pref);
  window.dispatchEvent(new CustomEvent(THEME_EVENT, { detail: pref }));
}

let installed = false;

/** Один раз на окно: применить сохранённый выбор и следить за изменениями. */
export function installTheme() {
  if (installed || typeof window === 'undefined') return;
  installed = true;
  try {
    // Ключ прежнего переключателя в боковой панели (до 0.4.x) - больше не используется.
    localStorage.removeItem('insapp-meet-theme');
  } catch {
    /* no-op */
  }
  applyThemePref(readThemePref());

  // Смена в другом окне приложения (настройки в главном -> плашка записи).
  window.addEventListener('storage', (e) => {
    if (e.key === THEME_KEY) applyThemePref(readThemePref());
  });

  // «Как в системе»: система переключила светлую/тёмную.
  try {
    window.matchMedia('(prefers-color-scheme: dark)').addEventListener('change', () => {
      if (readThemePref() === 'system' && systemTheme === null) applyClass(resolveTheme('system'));
    });
  } catch {
    /* старый WebView без addEventListener у MediaQueryList */
  }
  void tauriWindow().then((win) => {
    if (!win) return;
    win
      .onThemeChanged(({ payload }) => {
        if (payload !== 'light' && payload !== 'dark') return;
        if (readThemePref() !== 'system') return;
        systemTheme = payload;
        applyClass(payload);
      })
      .catch(() => {});
  });
}

/**
 * Скрипт для <head>: ставит класс до первой отрисовки, чтобы тёмная тема не мигала белым.
 * Для «Как в системе» берёт тему из prefers-color-scheme (окно потом уточнит через Tauri).
 */
export const THEME_BOOT_SCRIPT = `(function(){try{var p=localStorage.getItem('${THEME_KEY}');var d=p==='dark'||(p==='system'&&window.matchMedia&&window.matchMedia('(prefers-color-scheme: dark)').matches);var r=document.documentElement;if(d){r.classList.add('dark');}r.dataset.theme=d?'dark':'light';}catch(e){}})();`;
