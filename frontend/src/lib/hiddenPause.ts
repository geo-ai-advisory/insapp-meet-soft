/**
 * Окно скрыто, свёрнуто или закрыто другими окнами - все CSS-анимации на паузе
 * (html[data-im-hidden] в globals.css). WebKit и сам не рисует скрытую страницу, но так анимации
 * точно не тратят процессор, а при возврате продолжают с того же места. Geo 09.12: анимации
 * не должны грузить процессор.
 *
 * Атрибут ставится только по событию visibilitychange (после загрузки страницы), чтобы не расходиться
 * с разметкой при гидратации; data-атрибут React не перезаписывает.
 */
export function installHiddenPause() {
  if (typeof document === 'undefined') return;
  const w = window as unknown as { __imHiddenPause?: boolean };
  if (w.__imHiddenPause) return;
  w.__imHiddenPause = true;
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'hidden') document.documentElement.setAttribute('data-im-hidden', '');
    else document.documentElement.removeAttribute('data-im-hidden');
  });
}
