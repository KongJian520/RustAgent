import { useState } from "react";
import { Toaster, useToasts } from "./components/ui/Toaster";
import { ChatPage } from "./features/chat/ChatPage";
import {
  dictionaries,
  loadLocale,
  saveLocale,
  type Locale,
} from "./i18n";

export default function App() {
  const [theme, setTheme] = useState<"light" | "dark">("light");
  const [locale, setLocale] = useState<Locale>(() => loadLocale());
  const { toasts, pushToast, dismissToast } = useToasts();

  const toggleTheme = () => {
    const next = theme === "light" ? "dark" : "light";
    setTheme(next);
    document.documentElement.setAttribute("data-theme", next);
  };

  const toggleLocale = () => {
    const next: Locale = locale === "zh" ? "en" : "zh";
    setLocale(next);
    saveLocale(next);
  };

  return (
    <>
      <ChatPage
        theme={theme}
        locale={locale}
        t={dictionaries[locale]}
        onToggleTheme={toggleTheme}
        onToggleLocale={toggleLocale}
        onToast={pushToast}
      />
      <Toaster toasts={toasts} onDismiss={dismissToast} />
    </>
  );
}
