import { Select } from "@base-ui/react/select";
import { Check, ChevronDown } from "lucide-react";

export interface SelectFieldOption<T extends string = string> {
  value: T;
  label: string;
}

interface SelectFieldProps<T extends string = string> {
  value: T;
  options: readonly SelectFieldOption<T>[];
  onValueChange: (value: T) => void;
  ariaLabel?: string;
  disabled?: boolean;
  className?: string;
}

/**
 * Shared Base UI select control matching the workbench's visual tokens.
 * Replaces native `<select>` elements across settings and forms.
 */
export function SelectField<T extends string = string>({
  value,
  options,
  onValueChange,
  ariaLabel,
  disabled = false,
  className = "",
}: SelectFieldProps<T>) {
  return (
    <Select.Root
      value={value}
      disabled={disabled}
      onValueChange={(next) => {
        if (typeof next === "string") {
          onValueChange(next as T);
        }
      }}
    >
      <Select.Trigger
        aria-label={ariaLabel}
        className={`flex h-8 min-w-0 items-center justify-between gap-2 rounded-lg border px-2.5 text-[12.5px] outline-none transition-colors hover:bg-[var(--bg-hover)] disabled:opacity-50 ${className}`}
        style={{
          borderColor: "var(--border-strong)",
          background: "var(--bg-canvas)",
          color: "var(--text-primary)",
        }}
      >
        <Select.Value className="truncate">
          {(selected) =>
            options.find((opt) => opt.value === selected)?.label ??
            String(selected ?? "")
          }
        </Select.Value>
        <Select.Icon className="shrink-0">
          <ChevronDown className="h-3.5 w-3.5 opacity-65" />
        </Select.Icon>
      </Select.Trigger>
      <Select.Portal>
        <Select.Positioner sideOffset={4} className="z-[90]">
          <Select.Popup className="popover-surface min-w-[var(--anchor-width)] rounded-lg p-1 outline-none">
            <Select.List>
              {options.map((option) => (
                <Select.Item
                  key={option.value}
                  value={option.value}
                  className="flex cursor-default items-center justify-between gap-2 rounded-md px-2 py-1.5 text-[12.5px] outline-none data-[highlighted]:bg-[var(--bg-hover)]"
                >
                  <Select.ItemText>{option.label}</Select.ItemText>
                  <Select.ItemIndicator>
                    <Check
                      className="h-3.5 w-3.5 shrink-0"
                      style={{ color: "var(--status-run)" }}
                    />
                  </Select.ItemIndicator>
                </Select.Item>
              ))}
            </Select.List>
          </Select.Popup>
        </Select.Positioner>
      </Select.Portal>
    </Select.Root>
  );
}
