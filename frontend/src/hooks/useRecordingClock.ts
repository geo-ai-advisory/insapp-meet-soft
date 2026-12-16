'use client';

import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

interface RecState {
  is_recording: boolean;
  is_paused: boolean;
  active_duration: number | null;
  recording_duration?: number | null;
}

export interface RecordingClock {
  /** Секунды записи без пауз - это показывает таймер. */
  elapsed: number;
  /** Секунды с начала записи вместе с паузами - по ним считаем «начало в 11:30». */
  total: number;
  paused: boolean;
}

/** Сверка с движком (get_recording_state) - раз в 5 с; паузу и продолжение ловим сразу по событиям. */
const RESYNC_MS = 5000;

/**
 * Таймер записи. Источник истины - движок (get_recording_state), но спрашиваем его редко:
 * между сверками секунды считаются здесь по часам (performance.now), на паузе стоят.
 * Таймер просыпается ровно к смене секунды и перерисовывает экран раз в секунду.
 * Окно скрыто - таймер спит, при возврате сразу сверяется с движком.
 * Раньше движок опрашивался каждые 0,5 с в каждом окне (главное и пилюля) - Geo 09.12: интерфейс
 * не должен грузить процессор. Используют главный экран и пилюля записи (recording-indicator).
 */
export function useRecordingClock(active: boolean): RecordingClock {
  const [clock, setClock] = useState<RecordingClock>({ elapsed: 0, total: 0, paused: false });

  useEffect(() => {
    if (!active) return;
    let alive = true;
    let timer: ReturnType<typeof setTimeout> | null = null;
    // Последний ответ движка и момент (performance.now), когда он получен.
    let base: { act: number; tot: number; paused: boolean; at: number } | null = null;

    const publish = () => {
      if (!base) return;
      const dt = (performance.now() - base.at) / 1000;
      const elapsed = Math.floor(base.act + (base.paused ? 0 : dt));
      const total = Math.floor(base.tot + dt);
      const paused = base.paused;
      // «Всего» само по себе экран не перерисовывает: оно нужно только для времени начала.
      setClock((prev) => (prev.elapsed === elapsed && prev.paused === paused ? prev : { elapsed, total, paused }));
    };

    const schedule = () => {
      if (timer) clearTimeout(timer);
      timer = null;
      if (!alive || !base || base.paused || document.visibilityState === 'hidden') return;
      const v = base.act + (performance.now() - base.at) / 1000;
      const wait = Math.ceil((Math.floor(v) + 1 - v) * 1000) + 5;
      timer = setTimeout(() => {
        publish();
        schedule();
      }, wait);
    };

    const sync = async () => {
      try {
        const s = await invoke<RecState>('get_recording_state');
        if (!alive || !s) return;
        const act = s.active_duration ?? 0;
        base = { act, tot: s.recording_duration ?? act, paused: !!s.is_paused, at: performance.now() };
        publish();
        schedule();
      } catch { /* во время записи всегда доступно */ }
    };

    sync();
    const resync = setInterval(() => {
      if (document.visibilityState !== 'hidden') sync();
    }, RESYNC_MS);
    const onVisible = () => {
      if (document.visibilityState === 'visible') sync();
      else schedule(); // скрыто - schedule снимет таймер
    };
    document.addEventListener('visibilitychange', onVisible);
    const unlisten = ['recording-paused', 'recording-resumed'].map((ev) => listen(ev, () => { sync(); }));

    return () => {
      alive = false;
      if (timer) clearTimeout(timer);
      clearInterval(resync);
      document.removeEventListener('visibilitychange', onVisible);
      unlisten.forEach((p) => p.then((f) => f()).catch(() => {}));
    };
  }, [active]);

  return clock;
}
