import { useState } from "react";
import { ChatPage } from "./features/chat/ChatPage";

export default function App() {
  const [theme, setTheme] = useState<"light" | "dark">("light");

  const toggleTheme = () => {
    const next = theme === "light" ? "dark" : "light";
    setTheme(next);
    document.documentElement.setAttribute("data-theme", next);
  };

  return <ChatPage theme={theme} onToggleTheme={toggleTheme} />;
}
