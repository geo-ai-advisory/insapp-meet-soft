'use client';

import React, { useEffect, useState } from 'react';
import { Monitor, Moon, Sun } from 'lucide-react';
import { readThemePref, setThemePref, THEME_EVENT, THEME_KEY, type ThemePref } from '@/lib/theme';

/**
 * Настройки -> «Оформление»: светлая (по умолчанию), тёмная или как в системе.
 * Применяется сразу во всех окнах приложения (lib/theme.ts).
 */
const OPTIONS: { value: ThemePref; label: string; Icon: React.ComponentType<{ className?: string }> }[] = [
  { value: 'light', label: 'Светлая', Icon: Sun },
  { value: 'dark', label: 'Тёмная', Icon: Moon },
  { value: 'system', label: 'Как в системе', Icon: Monitor },
];

export function ThemeSettings() {
  const [pref, setPref] = useState<ThemePref>('light');

  useEffect(() => {
    const sync = () => setPref(readThemePref());
    const onStorage = (e: StorageEvent) => {
      if (e.key === THEME_KEY) sync();
    };
    sync();
    window.addEventListener(THEME_EVENT, sync);
    window.addEventListener('storage', onStorage);
    return () => {
      window.removeEventListener(THEME_EVENT, sync);
      window.removeEventListener('storage', onStorage);
    };
  }, []);

  return (
    <div role="radiogroup" aria-label="Тема оформления" className="grid grid-cols-3 gap-1 rounded-xl bg-secondary p-1">
      {OPTIONS.map(({ value, label, Icon }) => {
        const on = pref === value;
        return (
          <button
            key={value}
            type="button"
            role="radio"
            aria-checked={on}
            onClick={() => {
              setPref(value);
              setThemePref(value);
            }}
            className={`flex h-9 items-center justify-center gap-2 rounded-[10px] text-[13px] font-medium transition-colors ${
              on
                ? 'bg-card text-foreground shadow-[0_1px_2px_rgba(15,23,42,0.08)] dark:bg-im-tone dark:text-im-on-tone'
                : 'text-muted-foreground hover:text-foreground'
            }`}
          >
            <Icon className="h-4 w-4" />
            {label}
          </button>
        );
      })}
    </div>
  );
}
