'use client';

import { useCallback, useEffect, useMemo, useState } from 'react';

/**
 * Имена участников, заданные ВО ВРЕМЯ записи (встречи в базе ещё нет).
 * Живут в сессии до сохранения встречи, потом переносятся в неё (storageService).
 */
export const LIVE_SPEAKER_NAMES_KEY = 'insapp_live_speaker_names';

/**
 * Номера голосов, которым имя во время записи подставило узнавание по голосу (а не пользователь).
 * Такое имя угадано по первым секундам речи, пока разметка голосов ещё плывёт; при сохранении
 * приложение узнаёт голоса заново по всей записи, и его ответ главнее (см. pickLiveNamesToSave).
 */
export const LIVE_SPEAKER_AUTO_KEY = 'insapp_live_speaker_names_auto';

export function readLiveAutoKeys(): string[] {
  if (typeof window === 'undefined') return [];
  try {
    const v = JSON.parse(sessionStorage.getItem(LIVE_SPEAKER_AUTO_KEY) || '[]');
    return Array.isArray(v) ? v : [];
  } catch {
    return [];
  }
}

function writeLiveAutoKeys(keys: string[]) {
  try { sessionStorage.setItem(LIVE_SPEAKER_AUTO_KEY, JSON.stringify(Array.from(new Set(keys)))); } catch { /* имя всё равно видно на экране */ }
}

/**
 * Имена, от которых пользователь отказался во время записи: узнавание по голосу подставило коллегу, а говорит
 * другой человек (Geo 09.12: гость со стороны партнёра узнался как коллега - голоса похожи). До конца записи
 * узнавание это имя больше никому не подставляет; угаданное так при сохранении снимается (storageService).
 * Хранится в нижнем регистре.
 */
export const LIVE_SPEAKER_REJECTED_KEY = 'insapp_live_speaker_names_rejected';

export function readLiveRejected(): string[] {
  if (typeof window === 'undefined') return [];
  try {
    const v = JSON.parse(sessionStorage.getItem(LIVE_SPEAKER_REJECTED_KEY) || '[]');
    return Array.isArray(v) ? v : [];
  } catch {
    return [];
  }
}

function writeLiveRejected(names: string[]) {
  try { sessionStorage.setItem(LIVE_SPEAKER_REJECTED_KEY, JSON.stringify(Array.from(new Set(names)))); } catch { /* без памяти отказа узнавание может подставить имя снова */ }
}

/**
 * Пользователь переименовал номер во время записи. Было угаданное по голосу имя и стало другое - угаданное
 * запоминаем как отказ (rejected); вернул отказанное имя сам - отказ снимается.
 */
export function rejectOnRename(rejected: string[], prev: string | undefined, wasAuto: boolean, next: string): string[] {
  const low = (x: string) => x.trim().toLowerCase();
  let out = rejected.filter((r) => r !== low(next));
  if (wasAuto && prev && prev.trim() && low(prev) !== low(next)) out = [...out, low(prev)];
  return Array.from(new Set(out));
}

/**
 * Какие имена из записи переносить в сохранённую встречу.
 * Имя, данное пользователем, - всегда. Имя, угаданное по голосу во время записи, - нет: при сохранении
 * приложение узнаёт голоса заново по всей записи и подписывает тех, кого узнало уверенно, - решает оно.
 * Geo 28.10: живое угаданное имя перезаписало верное узнавание при сохранении. Geo 10.12: гость со стороны
 * партнёра во время записи узнался как коллега - угаданное имя переносилось во встречу,
 * даже когда узнавание по всей записи его не подтверждало, и резюме приписывало слова гостя коллеге.
 */
export function pickLiveNamesToSave(live: Record<string, string>, autoKeys: string[]): [string, string][] {
  const auto = new Set(autoKeys);
  return Object.entries(live).filter(([key, name]) => name.trim() && !auto.has(key));
}

/**
 * Подставить имена, узнанные по голосу во время записи (событие speakers-recognized).
 * Имя, данное пользователем, узнавание не трогает - ни у его номера, ни у другого номера с тем же
 * именем. Угаданное имя - только догадка и идёт за голосом: номер узнан как другой человек - имя
 * меняется, имя узнано у другого номера - переезжает туда. Geo 28.10: на 35-й минуте номер узнался
 * как коллега, потом разметка отдала номер гостю со стороны партнёра, и до конца встречи гость шёл
 * под именем коллеги - узнавание видело ошибку, но подставленное имя больше не менялось.
 * full - пришёл полный список узнанных сейчас: угаданное имя, которого в нём у этого номера больше нет,
 * снимается (голос номера перестал совпадать с коллегой - Geo 10.12).
 * Возвращает новые имена и номера с угаданными именами; null - ничего не изменилось.
 */
export function applyRecognized(
  names: Record<string, string>,
  autoKeys: string[],
  items: { speaker: string; name: string }[],
  rejected: string[] = [],
  full: boolean = false,
): { names: Record<string, string>; auto: string[] } | null {
  const auto = new Set(autoKeys);
  const next = { ...names };
  const same = (a: string, b: string) => a.trim().toLowerCase() === b.trim().toLowerCase();
  let changed = false;
  for (const it of items) {
    const name = (it.name || '').trim();
    if (!it.speaker || !name) continue;
    // Это имя пользователь уже исправил в этой записи - узнавание его больше не подставляет.
    if (rejected.some((r) => same(r, name))) continue;
    const cur = next[it.speaker];
    if (cur && (!auto.has(it.speaker) || same(cur, name))) continue;
    const holder = Object.keys(next).find((k) => k !== it.speaker && same(next[k], name));
    if (holder && !auto.has(holder)) continue;
    if (holder) {
      delete next[holder];
      auto.delete(holder);
    }
    next[it.speaker] = name;
    auto.add(it.speaker);
    changed = true;
  }
  if (full) {
    const want = new Map<string, string>();
    for (const it of items) if (it.speaker && (it.name || '').trim()) want.set(it.speaker, it.name.trim());
    for (const k of Array.from(auto)) {
      const w = want.get(k);
      if (w && next[k] !== undefined && same(next[k], w)) continue;
      if (next[k] !== undefined) delete next[k];
      auto.delete(k);
      changed = true;
    }
  }
  return changed ? { names: next, auto: Array.from(auto) } : null;
}

/**
 * Новая запись - имена с прошлой (прерванной, несохранённой) записи не переносим:
 * номера голосов у новой записи свои, «Собеседник 1» там - уже другой человек.
 */
export function resetLiveSpeakerNames() {
  if (typeof window === 'undefined') return;
  try {
    sessionStorage.removeItem(LIVE_SPEAKER_NAMES_KEY);
    sessionStorage.removeItem(LIVE_SPEAKER_AUTO_KEY);
    sessionStorage.removeItem(LIVE_SPEAKER_REJECTED_KEY);
  } catch { /* нет хранилища - нечего чистить */ }
}

/** Автоподпись голоса: "mic" -> «Вы», "system" -> «Собеседник», "system_N" -> «Собеседник N». */
export function speakerLabel(sp?: string): string | undefined {
  if (!sp) return undefined;
  if (sp === 'mic') return 'Вы';
  if (sp === 'system') return 'Собеседник';
  const guest = /^system_(\d+)$/.exec(sp);
  if (guest) return `Собеседник ${guest[1]}`;
  return sp;
}

export interface SpeakerNamesApi {
  /** Заданные пользователем (или узнанные по голосу) имена: "system_1" -> «Анна Смирнова». */
  names: Record<string, string>;
  /** Сохранить имя голоса (пустое имя - сбросить к автоподписи). */
  saveName: (key: string, name: string) => Promise<void>;
  /** Итоговая подпись: имя пользователя, иначе автоподпись («Вы» / «Собеседник N»). */
  labelFor: (sp?: string) => string | undefined;
}

/**
 * Имена участников встречи: загрузка, «голоса коллег» и сохранение.
 *
 * Логика перенесена без изменений из VirtualizedTranscriptView, чтобы имена были общими
 * у ленты реплик, строки участников и панели «Участники» главного экрана:
 *  - сохранённая встреча: имена из api_get_speaker_names, сохранение - api_set_speaker_name
 *    + переотправка встречи на сервер (дашборд и ссылка «Поделиться» видят новое имя);
 *  - идёт запись (meetingId нет): имена живут в sessionStorage, приложение присылает
 *    узнанные по голосу имена событием speakers-recognized - подставляем тем, кого
 *    пользователь не назвал сам; угаданное имя идёт за голосом (см. applyRecognized).
 *
 * enabled=false - хук ничего не грузит и не слушает (имена пришли снаружи).
 */
function readLiveNames(): Record<string, string> {
  if (typeof window === 'undefined') return {};
  try {
    const raw = sessionStorage.getItem(LIVE_SPEAKER_NAMES_KEY);
    return raw ? JSON.parse(raw) : {};
  } catch {
    return {}; // повреждённое значение - просто автоподписи
  }
}

export function useSpeakerNames(meetingId?: string, enabled: boolean = true): SpeakerNamesApi {
  // Идёт запись - имена сразу из сессии: первым же делом они уходят приложению (см. ниже),
  // пустой список на долю секунды снял бы защиту имён при пересмотре разметки.
  const [names, setNames] = useState<Record<string, string>>(() => (enabled && !meetingId ? readLiveNames() : {}));

  useEffect(() => {
    if (!enabled) return;
    // Идёт запись, встреча ещё не сохранена - имена живут в сессии.
    // Так участника можно назвать прямо во время разговора, и все его
    // реплики (уже сказанные и будущие) сразу идут под этим именем.
    if (!meetingId) {
      setNames(readLiveNames());
      return;
    }
    let alive = true;
    const load = () => import('@tauri-apps/api/core')
      .then(({ invoke }) => invoke<Record<string, string>>('api_get_speaker_names', { meetingId }))
      .then((n) => { if (alive && n) setNames(n); })
      .catch(() => { /* имён ещё нет - показываем автоподписи */ });
    load();
    // Собеседников без имени приложение подписывает по разговору («Иван, когда созвонимся?») перед резюме -
    // открытая встреча перечитывает имена (19.11.2026).
    let unlisten: (() => void) | undefined;
    import('@tauri-apps/api/event')
      .then(({ listen }) => listen<{ meeting_id: string }>('speaker-names-updated', (event) => {
        if (event.payload?.meeting_id === meetingId) load();
      }))
      .then((fn) => { if (alive) unlisten = fn; else fn(); })
      .catch(() => { /* dev-браузер без движка */ });
    return () => { alive = false; if (unlisten) unlisten(); };
  }, [meetingId, enabled]);

  // Голоса коллег: во время записи приложение раз в 10 с узнаёт собеседников по голосам из
  // прошлых встреч (имя, данное человеку раньше) и присылает полный список узнанных: новые имена
  // подставляются, переставшие совпадать - снимаются (см. applyRecognized).
  useEffect(() => {
    if (!enabled || meetingId) return;
    let unlisten: (() => void) | undefined;
    let alive = true;
    import('@tauri-apps/api/event')
      .then(({ listen }) =>
        listen<{ items: { speaker: string; name: string }[]; full?: boolean }>('speakers-recognized', (event) => {
          const items = event.payload?.items || [];
          const full = !!event.payload?.full;
          if (items.length === 0 && !full) return;
          // Имена - из сессии: туда же сразу пишет переименование (saveName).
          const res = applyRecognized(readLiveNames(), readLiveAutoKeys(), items, readLiveRejected(), full);
          if (!res) return;
          try {
            sessionStorage.setItem(LIVE_SPEAKER_NAMES_KEY, JSON.stringify(res.names));
          } catch { /* не сохранилось - имя всё равно видно на экране */ }
          writeLiveAutoKeys(res.auto);
          setNames(res.names);
        }),
      )
      .then((fn) => { if (alive) unlisten = fn; else fn(); })
      .catch(() => { /* dev-браузер без движка */ });
    return () => { alive = false; if (unlisten) unlisten(); };
  }, [meetingId, enabled]);

  // Идёт запись: имена отдаём приложению. Раз в 30 с оно пересматривает, кто есть кто, и без
  // имён могло отдать голос названного человека другому номеру - имя оставалось на пустом
  // номере, человек пропадал из списка (Geo 02.10). С именами названный номер в приоритете.
  // Угаданные по голосу имена тоже отдаём: ошибочное не застрянет - узнавание его поправит
  // (applyRecognized), а без них разметка после встречи путала голоса чаще (прогон
  // examples/names_live_replay.rs на встрече Geo 28.10).
  useEffect(() => {
    if (!enabled || meetingId) return;
    import('@tauri-apps/api/core')
      .then(({ invoke }) => invoke('diarization_set_live_names', { names }))
      .catch(() => { /* dev-браузер без движка или старое приложение - имена всё равно видны на экране */ });
  }, [names, meetingId, enabled]);

  const saveName = useCallback(async (key: string, name: string) => {
    setNames((prev) => {
      const next = { ...prev };
      if (name.trim()) next[key] = name.trim(); else delete next[key];
      return next;
    });

    // Запись идёт, встречи в базе ещё нет: запоминаем в сессии.
    // При сохранении встречи эти имена перенесутся в неё (см. storageService).
    if (!meetingId) {
      if (typeof window !== 'undefined') {
        try {
          const raw = sessionStorage.getItem(LIVE_SPEAKER_NAMES_KEY);
          const map: Record<string, string> = raw ? JSON.parse(raw) : {};
          const autoKeys = readLiveAutoKeys();
          // Угаданное по голосу имя исправлено на другое - узнавание больше не подставит его до конца записи.
          if (name.trim()) writeLiveRejected(rejectOnRename(readLiveRejected(), map[key], autoKeys.includes(key), name));
          if (name.trim()) map[key] = name.trim(); else delete map[key];
          sessionStorage.setItem(LIVE_SPEAKER_NAMES_KEY, JSON.stringify(map));
          // Назвал сам - имя пользователя, при сохранении оно главнее узнавания по голосу.
          writeLiveAutoKeys(autoKeys.filter((k) => k !== key));
        } catch { /* не сохранилось - имя всё равно видно на экране */ }
      }
      return;
    }

    try {
      const { invoke } = await import('@tauri-apps/api/core');
      await invoke('api_set_speaker_name', { meetingId, speakerKey: key, displayName: name.trim() });
      // Обновляем встречу на сервере, иначе в дашборде и по ссылке
      // «Поделиться» осталась бы прежняя подпись («Собеседник 1»).
      // Встречи, помеченные «только локально», команда не тронет.
      try {
        await invoke('insapp_upload_meeting_by_id', { meetingId });
      } catch (e) {
        console.warn('[insapp-meet] имя сохранено локально, на сервере обновится позже', e);
      }
    } catch (e) {
      console.warn('[insapp-meet] не удалось сохранить имя участника', e);
    }
  }, [meetingId]);

  const labelFor = useCallback(
    (sp?: string) => (sp && names[sp]) || speakerLabel(sp),
    [names],
  );

  // Один и тот же объект, пока имена не менялись, - лента не перерисовывается от тиков таймера записи.
  return useMemo(() => ({ names, saveName, labelFor }), [names, saveName, labelFor]);
}
