import { useCallback, useEffect, useState } from "react";
import { getSettings, onSettingsChanged, updateSettings, type Settings, type SettingsPatch, type Theme } from "../lib/api";
import { useToast } from "../components/Toast";

/** Show `theme` now and on the next launch's first paint (see index.html). */
function applyTheme(theme: Theme) {
  document.documentElement.dataset.theme = theme;
  localStorage.setItem("theme", theme);
}

/**
 * The stored settings (null until loaded) and `update` to change them.
 * A theme change shows at once and is undone if saving fails.
 */
export function useSettings() {
  const { report } = useToast();
  const [settings, setSettings] = useState<Settings | null>(null);

  useEffect(() => {
    const load = () =>
      void getSettings()
        .then((s) => {
          applyTheme(s.appearance.theme);
          setSettings(s);
        })
        .catch(report);
    load();
    return onSettingsChanged(load);
  }, [report]);

  const update = useCallback(
    async (patch: SettingsPatch) => {
      const theme = patch.appearance?.theme;
      const previousTheme = settings?.appearance.theme ?? "system";
      if (theme) {
        applyTheme(theme);
        setSettings((s) => s && { ...s, appearance: { theme } });
      }
      try {
        setSettings(await updateSettings(patch));
      } catch (err) {
        if (theme) {
          applyTheme(previousTheme);
          setSettings((s) => s && { ...s, appearance: { theme: previousTheme } });
        }
        report(err);
      }
    },
    [settings, report],
  );

  return { settings, update };
}
