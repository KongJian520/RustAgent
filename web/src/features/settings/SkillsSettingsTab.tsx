import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Accordion } from "@base-ui/react/accordion";
import { Button } from "@base-ui/react/button";
import { Switch } from "@base-ui/react/switch";
import { BookOpen, ChevronDown, RefreshCw } from "lucide-react";
import { listSkills, updateSkillsConfig } from "../../api/skills";
import type { SkillInfo, SkillSource } from "../../api/types";
import type {
  SettingsSectionContext,
  SettingsSectionDefinition,
} from "./settingsTypes";

function SkillsSettingsTab({
  open,
  isActive,
  onToast,
}: SettingsSectionContext) {
  const { t } = useTranslation();
  const [skills, setSkills] = useState<SkillInfo[]>([]);
  const [disabledNames, setDisabledNames] = useState<string[]>([]);
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const [expanded, setExpanded] = useState<string[]>([]);

  const load = useCallback(async () => {
    setLoading(true);
    try {
      const res = await listSkills();
      setSkills(res.skills);
      setDisabledNames(res.config.disabled);
    } catch (err) {
      onToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  }, [onToast]);

  useEffect(() => {
    if (!open) {
      setExpanded([]);
      return;
    }
    if (!isActive) return;
    void load();
  }, [open, isActive, load]);

  const handleToggle = async (skill: SkillInfo, nextEnabled: boolean) => {
    setSaving(true);
    try {
      const nextDisabled = nextEnabled
        ? disabledNames.filter((name) => name !== skill.name)
        : Array.from(new Set([...disabledNames, skill.name]));
      const res = await updateSkillsConfig({ disabled: nextDisabled });
      setSkills(res.skills);
      setDisabledNames(res.config.disabled);
      onToast("success", t("skillsSaved"));
    } catch (err) {
      onToast("error", err instanceof Error ? err.message : String(err));
    } finally {
      setSaving(false);
    }
  };

  const sourceLabel = (source: SkillSource) => {
    if (source === "workspace") return t("skillsSourceWorkspace");
    if (source === "user_agents") return t("skillsSourceUserAgents");
    return t("skillsSourceGlobal");
  };

  return (
    <div className="space-y-3">
      <div className="flex items-center justify-between gap-2">
        <span
          className="text-[12px] font-medium"
          style={{ color: "var(--text-secondary)" }}
        >
          {t("skillsTitle")} ({skills.length})
        </span>
        <Button
          type="button"
          disabled={loading}
          onClick={() => void load()}
          className="inline-flex h-7 shrink-0 items-center gap-1 rounded-lg border px-2.5 text-[12px] font-medium transition-colors hover:bg-[var(--bg-hover)] disabled:opacity-50"
          style={{
            borderColor: "var(--border-strong)",
            background: "var(--bg-surface)",
          }}
        >
          <RefreshCw
            className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`}
          />
          <span>{t("auditRefresh")}</span>
        </Button>
      </div>

      {skills.length === 0 ? (
        <div
          className="rounded-xl border px-4 py-6 text-center text-[12.5px]"
          style={{
            borderColor: "var(--border-hairline)",
            color: "var(--text-muted)",
          }}
        >
          {loading ? t("loading") : t("skillsEmpty")}
        </div>
      ) : (
        <Accordion.Root
          value={expanded}
          onValueChange={(values) =>
            setExpanded(values.filter((v): v is string => typeof v === "string"))
          }
          className="space-y-2"
        >
          {skills.map((skill) => {
            const isOpen = expanded.includes(skill.name);
            return (
              <Accordion.Item
                key={skill.name}
                value={skill.name}
                className="overflow-hidden rounded-xl border transition-colors"
                style={{
                  borderColor: isOpen
                    ? "var(--border-strong)"
                    : "var(--border-hairline)",
                  background: "var(--bg-surface)",
                  opacity: skill.enabled ? 1 : 0.68,
                }}
              >
                <div className="flex items-center gap-2 pr-3">
                  <Accordion.Header className="min-w-0 flex-1">
                    <Accordion.Trigger
                      type="button"
                      className="flex w-full min-w-0 items-center gap-2 px-3.5 py-2.5 text-left outline-none transition-colors hover:bg-[var(--bg-hover)]"
                    >
                      <ChevronDown
                        className="h-4 w-4 shrink-0 transition-transform duration-150"
                        style={{
                          color: "var(--text-muted)",
                          transform: isOpen ? "rotate(180deg)" : "rotate(0deg)",
                        }}
                      />
                      <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <code className="truncate font-mono text-[13px] font-medium">
                            {skill.name}
                          </code>
                          <span
                            className="shrink-0 font-mono text-[11px]"
                            style={{ color: "var(--text-muted)" }}
                          >
                            {sourceLabel(skill.source)}
                          </span>
                        </div>
                        <p
                          className="mt-0.5 truncate text-[11.5px]"
                          style={{ color: "var(--text-muted)" }}
                        >
                          {skill.description}
                        </p>
                      </div>
                    </Accordion.Trigger>
                  </Accordion.Header>

                  <Switch.Root
                    checked={skill.enabled}
                    disabled={saving}
                    aria-label={t("skillsToggleAria", { name: skill.name })}
                    onCheckedChange={(checked) =>
                      void handleToggle(skill, checked)
                    }
                    className="relative inline-flex h-[18px] w-8 shrink-0 cursor-pointer items-center rounded-full border p-0.5 transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[color:var(--accent-warm)] disabled:cursor-not-allowed disabled:opacity-45"
                    style={{
                      background: skill.enabled
                        ? "var(--accent-warm)"
                        : "var(--bg-subtle)",
                      borderColor: skill.enabled
                        ? "var(--accent-warm)"
                        : "var(--border-strong)",
                    }}
                  >
                    <Switch.Thumb
                      className="block h-3 w-3 rounded-full shadow-sm transition-transform duration-150"
                      style={{
                        background: "var(--bg-surface)",
                        transform: skill.enabled
                          ? "translateX(14px)"
                          : "translateX(0px)",
                      }}
                    />
                  </Switch.Root>
                </div>

                <Accordion.Panel className="h-[var(--accordion-panel-height)] overflow-hidden transition-[height,opacity] duration-200 ease-out data-[ending-style]:h-0 data-[ending-style]:opacity-0 data-[starting-style]:h-0 data-[starting-style]:opacity-0">
                  <div
                    className="space-y-2 border-t px-3.5 py-3"
                    style={{ borderColor: "var(--border-hairline)" }}
                  >
                    <div
                      className="break-all font-mono text-[11px]"
                      style={{ color: "var(--text-muted)" }}
                    >
                      {skill.path}
                    </div>
                    <pre
                      className="thin-scroll max-h-64 overflow-auto whitespace-pre-wrap break-words rounded-lg border p-2.5 font-mono text-[11.5px] leading-relaxed"
                      style={{
                        backgroundColor: "var(--bg-canvas)",
                        borderColor: "var(--border-hairline)",
                        color: "var(--text-secondary)",
                      }}
                    >
                      {skill.body}
                    </pre>
                  </div>
                </Accordion.Panel>
              </Accordion.Item>
            );
          })}
        </Accordion.Root>
      )}
    </div>
  );
}

export const skillsSettingsSection: SettingsSectionDefinition = {
  id: "skills",
  labelKey: "skillsTab",
  Icon: BookOpen,
  panelClassName: "space-y-3",
  render: (ctx) => <SkillsSettingsTab {...ctx} />,
};
