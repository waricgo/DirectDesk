import { desktopCapturer, screen, session } from 'electron';
import { ScreenInfo } from '../../../protocol/messages';

let activeDisplayId: string | null = null;

export function getAvailableScreens(): ScreenInfo[] {
  const displays = screen.getAllDisplays();
  const primaryId = String(screen.getPrimaryDisplay().id);
  return displays.map((d, idx) => ({
    id: String(d.id),
    name: d.label || `Монитор ${idx + 1} (${d.size.width}x${d.size.height})`,
    width: Math.round(d.bounds.width * d.scaleFactor),
    height: Math.round(d.bounds.height * d.scaleFactor),
    isPrimary: String(d.id) === primaryId,
  }));
}

export function setSelectedDisplayId(displayId: string | null): void {
  activeDisplayId = displayId;
}

export function getSelectedDisplay() {
  const displays = screen.getAllDisplays();
  if (activeDisplayId) {
    const match = displays.find((d) => String(d.id) === activeDisplayId);
    if (match) return match;
  }
  return screen.getPrimaryDisplay();
}

export function registerDisplayMediaHandler(): void {
  session.defaultSession.setDisplayMediaRequestHandler(async (_request, callback) => {
    try {
      const sources = await desktopCapturer.getSources({ types: ['screen'] });
      if (sources.length === 0) {
        callback({});
        return;
      }
      const selected = getSelectedDisplay();
      const target =
        sources.find((s) => s.display_id === String(selected.id)) ?? sources[0];

      callback({
        video: target,
        audio: 'loopback',
      });
    } catch {
      callback({});
    }
  });
}
