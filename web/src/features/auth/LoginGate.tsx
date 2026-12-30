import { useEffect, useRef, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@base-ui/react/button";
import { Lock } from "lucide-react";
import { loginWithPassword } from "../../api/auth";

interface LoginGateProps {
  onUnlocked: () => void;
}

export function LoginGate({ onUnlocked }: LoginGateProps) {
  const { t } = useTranslation();
  const [password, setPassword] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const inputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    inputRef.current?.focus();
  }, []);

  const handleSubmit = async (event: FormEvent) => {
    event.preventDefault();
    if (!password || submitting) return;
    setSubmitting(true);
    setError(null);
    try {
      const status = await loginWithPassword(password);
      if (status.authenticated) {
        setPassword("");
        onUnlocked();
      } else {
        setError(t("authInvalidPassword"));
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : t("authInvalidPassword"));
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <main
      className="flex min-h-screen w-full items-center justify-center px-4"
      style={{
        background: "var(--bg-canvas)",
        color: "var(--text-primary)",
      }}
    >
      <form
        onSubmit={(event) => void handleSubmit(event)}
        className="w-full max-w-[360px] space-y-4 rounded-2xl border p-6 shadow-sm"
        style={{
          borderColor: "var(--border-hairline)",
          background: "var(--bg-surface)",
        }}
      >
        <div className="flex items-center gap-3">
          <div
            className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl border"
            style={{
              borderColor: "var(--border-hairline)",
              background: "var(--bg-canvas)",
            }}
          >
            <Lock
              className="h-4 w-4"
              style={{ color: "var(--text-secondary)" }}
            />
          </div>
          <div className="min-w-0">
            <h1 className="text-[15px] font-semibold tracking-tight">
              {t("authUnlockTitle")}
            </h1>
            <p
              className="mt-0.5 text-[12px]"
              style={{ color: "var(--text-muted)" }}
            >
              {t("authUnlockDesc")}
            </p>
          </div>
        </div>

        <div className="space-y-2">
          <input
            ref={inputRef}
            type="password"
            value={password}
            autoComplete="current-password"
            disabled={submitting}
            onChange={(e) => setPassword(e.target.value)}
            placeholder={t("authPasswordPlaceholder")}
            className="h-10 w-full rounded-lg border px-3 text-[13px] outline-none"
            style={{
              borderColor: "var(--border-strong)",
              background: "var(--bg-canvas)",
              color: "var(--text-primary)",
            }}
          />
          {error && (
            <div className="text-[12px] text-[var(--status-error)]">{error}</div>
          )}
        </div>

        <Button
          type="submit"
          disabled={submitting || password.length === 0}
          className="h-9 w-full rounded-lg text-[13px] font-medium transition-opacity hover:opacity-90 disabled:opacity-40"
          style={{
            background: "var(--accent-solid)",
            color: "var(--accent-solid-text)",
          }}
        >
          {submitting ? t("authUnlocking") : t("authUnlockButton")}
        </Button>
      </form>
    </main>
  );
}
