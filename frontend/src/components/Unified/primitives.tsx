'use client';

/**
 * Мелкие элементы главного экрана INmeet (эталон b-air): волнистый прогресс, полоска,
 * круглые аватары с инициалами, точка записи, «уровни» звука, разделитель «·».
 */

import React, { useEffect, useRef, useState } from 'react';

/**
 * Волнистый прогресс (M3 Expressive): волна до p*w, потом ровный трек и точка-стоп. run - волна «течёт».
 *
 * Волна рисуется один раз и не перерисовывается: SVG с запасом в два периода слева лежит в обёртке
 * шириной ровно в один период, и бег - это сдвиг обёртки на свою ширину (transform у HTML-элемента,
 * его WebKit двигает видеокартой). Раньше анимировался transform у пути внутри SVG - WebKit
 * перерисовывал SVG каждый кадр: одна маленькая волна «резюме готовится» в списке брала ~20% ядра.
 * Обрезка по прогрессу - обычный overflow: hidden со скруглением (как прежний clipPath с rx = sw/2).
 */
export function Wave({
  w, h = 10, p = 1, amp = 2, half = 4, sw = 2.4, track = true, run = true, dot = true, className = '',
}: {
  w: number; h?: number; p?: number; amp?: number; half?: number; sw?: number;
  track?: boolean; run?: boolean; dot?: boolean; className?: string;
}) {
  const y = h / 2;
  const pp = Math.max(0, Math.min(1, p));
  const xe = Math.max(sw, pp * w);
  const period = 2 * half;
  const lead = 2 * period; // запас слева: при сдвиге на период слева не появляется пустота
  const n = Math.ceil((lead + xe) / half) + 4;
  const pathW = Number(((n + 1) * half).toFixed(2)); // путь от 0 до (n + 1) * half
  const d = `M0 ${y.toFixed(1)} q${(half / 2).toFixed(2)} ${(-amp * 2).toFixed(2)} ${half.toFixed(2)} 0` + ` t${half.toFixed(2)} 0`.repeat(n);
  const gap = 4;
  const x1 = xe + gap;
  const x2 = w - (sw / 2 + (dot ? 4 : 0));
  return (
    <span className={`relative block flex-none ${className}`} style={{ width: w, height: h }} aria-hidden="true">
      <span className="absolute left-0 top-0 block overflow-hidden" style={{ width: xe, height: h, borderRadius: sw / 2 }}>
        <span className={`absolute top-0 block ${run ? 'im-wave-run' : ''}`} style={{ left: -lead, width: period, height: h }}>
          <svg className="block" width={pathW} height={h} viewBox={`0 0 ${pathW} ${h}`}>
            <path d={d} fill="none" stroke="currentColor" strokeWidth={sw} strokeLinecap="round" />
          </svg>
        </span>
      </span>
      {track && pp < 1 && (
        <svg className="absolute left-0 top-0 block overflow-visible" width={w} height={h} viewBox={`0 0 ${w} ${h}`}>
          {x2 > x1 && (
            <path d={`M${x1.toFixed(1)} ${y.toFixed(1)}H${x2.toFixed(1)}`} stroke="var(--im-data-t)" fill="none" strokeWidth={sw} strokeLinecap="round" />
          )}
          {dot && (
            <circle cx={(w - sw / 2 - 0.2).toFixed(1)} cy={y.toFixed(1)} r={(sw / 2 + 0.1).toFixed(2)} fill="currentColor" />
          )}
        </svg>
      )}
    </span>
  );
}

/** Ровная полоска доли речи. */
export function FlatBar({ w, h = 6, p = 0.5, className = '' }: { w: number; h?: number; p?: number; className?: string }) {
  const pp = Math.max(0, Math.min(1, p));
  return (
    <svg className={`block ${className}`} width={w} height={h} viewBox={`0 0 ${w} ${h}`} aria-hidden="true">
      <rect x="0" y="0" width={w} height={h} rx={h / 2} fill="var(--im-data-t)" />
      <rect x="0" y="0" width={Math.max(h, pp * w).toFixed(1)} height={h} rx={h / 2} fill="currentColor" />
    </svg>
  );
}

/** Ширина элемента (для полосок и волн на всю ширину карточки). */
export function useElementWidth<T extends HTMLElement>(fallback: number) {
  const ref = useRef<T | null>(null);
  const [width, setWidth] = useState(fallback);
  useEffect(() => {
    const el = ref.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver((entries) => {
      const w = Math.floor(entries[0]?.contentRect.width || 0);
      if (w > 0) setWidth(w);
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  return { ref, width };
}

/**
 * Круглый аватар с инициалами. «Вы» - синий круг с белыми буквами,
 * остальные - светло-голубой круг с синими, неизвестный голос - «?».
 */
export function Avatar({
  initials, me = false, size = 22, fontSize, className = '', title,
}: { initials: string; me?: boolean; size?: number; fontSize?: number; className?: string; title?: string }) {
  const fs = fontSize ?? Math.max(8, Math.round(size * 0.4));
  return (
    <i
      title={title}
      aria-hidden={title ? undefined : true}
      className={`grid flex-none place-items-center rounded-full not-italic font-bold leading-none tracking-[0.02em] ${
        me ? 'bg-im-acc text-white' : 'bg-im-tone text-im-on-tone'
      } ${className}`}
      style={{ width: size, height: size, fontSize: fs }}
    >
      {initials}
    </i>
  );
}

/** Красная пульсирующая точка записи. */
export function RecDot({ className = '' }: { className?: string }) {
  return <i className={`im-rdot block h-2 w-2 flex-none rounded-full bg-im-rec ${className}`} aria-hidden="true" />;
}

/** «Уровень» звука - три пляшущие полоски. */
export function Lvl({ className = '' }: { className?: string }) {
  return (
    <span className={`im-lvl ml-px inline-flex h-[11px] items-center gap-[1.5px] ${className}`} aria-hidden="true">
      <i /><i /><i />
    </span>
  );
}

/** Разделитель «·». */
export function Dot() {
  return <span className="text-im-dotm" aria-hidden="true">·</span>;
}
