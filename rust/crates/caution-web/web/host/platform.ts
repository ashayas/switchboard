export interface PlatformCallbacks {
  readClipboard(): Promise<string>;
  openURL(url: string): void;
  notify(title: string, body: string): void;
  watchSystem(fn: (reducedMotion: boolean, dark: boolean) => void): [boolean, boolean];
}

export function platformCallbacks(): PlatformCallbacks {
  return {
    async readClipboard() {
      // a denied permission or an insecure origin reads as an empty clipboard
      try {
        return await navigator.clipboard.readText();
      } catch {
        return '';
      }
    },
    openURL(url) {
      window.open(url, '_blank', 'noopener,noreferrer');
    },
    notify(title, body) {
      if (typeof Notification === 'undefined' || Notification.permission === 'denied') return;
      const show = () => new Notification(title, { body });
      if (Notification.permission === 'granted') {
        show();
        return;
      }
      void Notification.requestPermission().then((p) => {
        if (p === 'granted') show();
      });
    },
    watchSystem(fn) {
      const motion = matchMedia('(prefers-reduced-motion: reduce)');
      const dark = matchMedia('(prefers-color-scheme: dark)');
      const report = () => fn(motion.matches, dark.matches);
      motion.addEventListener('change', report);
      dark.addEventListener('change', report);
      return [motion.matches, dark.matches];
    },
  };
}
