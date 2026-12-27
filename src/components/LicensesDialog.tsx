import { useEffect, useId, useRef, useState, type ReactNode } from "react";

import { THIRD_PARTY_LICENSES, type LicenseEntry, type LicenseGroup } from "../data/licenses";
import { GENERATED_NPM_LICENSE_GROUPS, RUST_NOTICES_TEXT } from "../data/licenses.generated";

const LICENSE_TEXT_PRE_CLASS =
  "whitespace-pre-wrap font-mono text-label leading-relaxed text-[#b2b2b2] normal-case select-text border-t border-[#e5e5e5]/10 pt-2 mt-1";

/**
 * Baseline expand state broadcast by the [ expand all ] / [ collapse all ]
 * control. `nonce` changes on every click so cards re-sync even when the
 * expanded flag itself did not change; manual per-card toggles still win
 * afterwards because they only touch the card's own state.
 */
type ExpandSignal = { nonce: number; expanded: boolean };

const COLLAPSED_SIGNAL: ExpandSignal = { nonce: 0, expanded: false };

type LicensesDialogProps = {
  open: boolean;
  onClose: () => void;
};

export function LicensesDialog({ open, onClose }: LicensesDialogProps) {
  const closeButtonRef = useRef<HTMLButtonElement>(null);
  const [expandSignal, setExpandSignal] = useState<ExpandSignal>(COLLAPSED_SIGNAL);

  useEffect(() => {
    if (open) {
      closeButtonRef.current?.focus();
    } else {
      // Reset the baseline while closed so every fresh open starts collapsed.
      setExpandSignal((signal) =>
        signal.nonce === 0 && !signal.expanded ? signal : COLLAPSED_SIGNAL
      );
    }
  }, [open]);

  if (!open) return null;

  return (
    <div
      className="fixed inset-0 z-[9999] flex items-center justify-center bg-black/85 p-6 font-sans"
      role="presentation"
      onKeyDown={(event) => {
        if (event.key === "Escape") {
          // Close only this dialog — keep the settings dialog beneath open.
          event.stopPropagation();
          onClose();
        }
      }}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby="licenses-dialog-title"
        className="w-full max-w-xl max-h-[80vh] flex flex-col border border-[#e5e5e5]/15 bg-[#0f0e12] motion-safe:animate-[impeccable-dialog-in_150ms_cubic-bezier(0.16,1,0.3,1)]"
      >
        <div className="h-11 shrink-0 border-b border-[#e5e5e5]/10 bg-[#0a090d] flex items-center justify-between px-4 select-none">
          <div className="flex items-center gap-2 min-w-0">
            <span className="font-mono text-label tracking-normal text-[#b2b2b2] lowercase">
              system
            </span>
            <span className="font-mono text-label tracking-normal text-[#3a3a41]">——————</span>
            <span
              id="licenses-dialog-title"
              className="font-mono text-label tracking-normal text-[#f5f5f5] lowercase"
            >
              third-party licenses
            </span>
          </div>
          <div className="flex items-center gap-1">
            <button
              type="button"
              onClick={() => {
                setExpandSignal((signal) => ({ nonce: signal.nonce + 1, expanded: true }));
              }}
              className="px-2 py-1.5 font-mono text-label tracking-normal lowercase text-[#b2b2b2] hover:text-[#f5f5f5] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-1 transition-colors duration-150 cursor-pointer rounded-none"
            >
              [ expand all ]
            </button>
            <button
              type="button"
              onClick={() => {
                setExpandSignal((signal) => ({ nonce: signal.nonce + 1, expanded: false }));
              }}
              className="px-2 py-1.5 font-mono text-label tracking-normal lowercase text-[#b2b2b2] hover:text-[#f5f5f5] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-1 transition-colors duration-150 cursor-pointer rounded-none"
            >
              [ collapse all ]
            </button>
            <button
              ref={closeButtonRef}
              type="button"
              onClick={onClose}
              aria-label="close third-party licenses"
              className="px-2 py-1.5 -mr-2 font-mono text-label tracking-normal text-[#b2b2b2] hover:text-[#f5f5f5] focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-1 transition-colors duration-150 cursor-pointer rounded-none"
            >
              [ × ]
            </button>
          </div>
        </div>

        <div className="flex-1 overflow-y-auto p-5 flex flex-col gap-4">
          <SectionLabel>// application components</SectionLabel>
          {THIRD_PARTY_LICENSES.map((entry) => (
            <LicenseCard key={entry.name} entry={entry} expandSignal={expandSignal} />
          ))}

          {GENERATED_NPM_LICENSE_GROUPS.length > 0 && (
            <>
              <SectionLabel>// npm packages</SectionLabel>
              {GENERATED_NPM_LICENSE_GROUPS.map((group, index) => (
                <LicenseGroupCard
                  key={`${group.license}:${index}`}
                  group={group}
                  expandSignal={expandSignal}
                />
              ))}
            </>
          )}

          {RUST_NOTICES_TEXT.length > 0 && (
            <>
              <SectionLabel>// rust crates</SectionLabel>
              <RustNoticesCard text={RUST_NOTICES_TEXT} expandSignal={expandSignal} />
            </>
          )}
        </div>
      </div>
    </div>
  );
}

function SectionLabel({ children }: { children: ReactNode }) {
  return (
    <p className="font-mono text-label tracking-normal text-[#a0a0a5] lowercase">
      {children}
    </p>
  );
}

/** Syncs a card's own expanded state to the latest expand-all baseline. */
function useExpandSignal(expandSignal: ExpandSignal): [boolean, () => void] {
  const [expanded, setExpanded] = useState(expandSignal.expanded);

  useEffect(() => {
    setExpanded(expandSignal.expanded);
  }, [expandSignal]);

  return [expanded, () => { setExpanded((value) => !value); }];
}

function LicenseCard({ entry, expandSignal }: { entry: LicenseEntry; expandSignal: ExpandSignal }) {
  const [expanded, toggleExpanded] = useExpandSignal(expandSignal);
  const textId = useId();

  return (
    <article className="border border-[#e5e5e5]/10 bg-[#0a090d] p-4 flex flex-col gap-2">
      <div className="flex items-center justify-between gap-3">
        <h4 className="text-label font-semibold text-[#f5f5f5] normal-case">{entry.name}</h4>
        <span className="shrink-0 font-mono text-tiny tracking-normal lowercase border px-1.5 py-0.5 text-[#b2b2b2]/60 border-[#b2b2b2]/20">
          {entry.license}
        </span>
      </div>
      <p className="font-mono text-label tracking-normal text-[#b2b2b2] normal-case whitespace-pre-line select-text">
        {entry.copyright}
      </p>
      {entry.note && (
        <p className="font-mono text-label tracking-normal text-[#a0a0a5] normal-case select-text">
          {entry.note}
        </p>
      )}
      {entry.text && !expanded && (
        <p className="font-mono text-label tracking-normal text-[#a0a0a5]/70 normal-case select-text truncate">
          {previewLine(entry.text)}
        </p>
      )}
      {entry.text && (
        <LicenseToggleButton
          expanded={expanded}
          textId={textId}
          entryName={entry.name}
          onToggle={toggleExpanded}
        />
      )}
      {entry.text && expanded && (
        <pre id={textId} className={LICENSE_TEXT_PRE_CLASS}>
          {entry.text}
        </pre>
      )}
    </article>
  );
}

function LicenseGroupCard({
  group,
  expandSignal,
}: {
  group: LicenseGroup;
  expandSignal: ExpandSignal;
}) {
  const [expanded, toggleExpanded] = useExpandSignal(expandSignal);
  const textId = useId();
  const title = groupTitle(group);

  return (
    <article className="border border-[#e5e5e5]/10 bg-[#0a090d] p-4 flex flex-col gap-2">
      <div className="flex items-center justify-between gap-3">
        <h4 className="text-label font-semibold text-[#f5f5f5] normal-case">
          {title}
          {group.packages.length > 1 && (
            <span className="ml-1.5 font-mono text-label font-normal tracking-normal text-[#a0a0a5]">
              · {group.packages.length} packages
            </span>
          )}
        </h4>
        <span className="shrink-0 font-mono text-tiny tracking-normal lowercase border px-1.5 py-0.5 text-[#b2b2b2]/60 border-[#b2b2b2]/20">
          {group.license}
        </span>
      </div>
      <PackageRoster packages={group.packages} />
      {!expanded && (
        <p className="font-mono text-label tracking-normal text-[#a0a0a5]/70 normal-case select-text truncate">
          {previewLine(group.text)}
        </p>
      )}
      <LicenseToggleButton
        expanded={expanded}
        textId={textId}
        entryName={title}
        onToggle={toggleExpanded}
      />
      {expanded && (
        <pre id={textId} className={LICENSE_TEXT_PRE_CLASS}>
          {group.text}
        </pre>
      )}
    </article>
  );
}

function PackageRoster({ packages }: { packages: LicenseGroup["packages"] }) {
  // Single-package groups already show the package name in the card title —
  // render just its copyright line, matching the curated card layout.
  if (packages.length === 1) {
    const copyright = packages[0].copyright;
    return copyright ? (
      <p className="font-mono text-label tracking-normal text-[#b2b2b2] normal-case select-text">
        {copyright}
      </p>
    ) : null;
  }

  return (
    <ul className="flex flex-col gap-1">
      {packages.map((pkg) => (
        <li key={pkg.name} className="flex items-baseline gap-2 min-w-0">
          <span className="shrink-0 font-mono text-label tracking-normal text-[#f5f5f5] normal-case select-text">
            {pkg.name}
          </span>
          {pkg.copyright && (
            <span className="min-w-0 font-mono text-label tracking-normal text-[#b2b2b2] normal-case select-text truncate">
              {pkg.copyright}
            </span>
          )}
        </li>
      ))}
    </ul>
  );
}

function RustNoticesCard({ text, expandSignal }: { text: string; expandSignal: ExpandSignal }) {
  const [expanded, toggleExpanded] = useExpandSignal(expandSignal);
  const textId = useId();

  return (
    <article className="border border-[#e5e5e5]/10 bg-[#0a090d] p-4 flex flex-col gap-2">
      <div className="flex items-center justify-between gap-3">
        <h4 className="text-label font-semibold text-[#f5f5f5] normal-case">
          rust crates (tauri backend)
        </h4>
        <span className="shrink-0 font-mono text-tiny tracking-normal lowercase border px-1.5 py-0.5 text-[#b2b2b2]/60 border-[#b2b2b2]/20">
          various licenses
        </span>
      </div>
      <LicenseToggleButton
        expanded={expanded}
        textId={textId}
        entryName="rust crates (tauri backend)"
        onToggle={toggleExpanded}
      />
      {expanded && (
        <pre id={textId} className={LICENSE_TEXT_PRE_CLASS}>
          {text}
        </pre>
      )}
    </article>
  );
}

type LicenseToggleButtonProps = {
  expanded: boolean;
  textId: string;
  entryName: string;
  onToggle: () => void;
};

function LicenseToggleButton({ expanded, textId, entryName, onToggle }: LicenseToggleButtonProps) {
  return (
    <button
      type="button"
      aria-expanded={expanded}
      aria-controls={textId}
      aria-label={`${expanded ? "hide" : "show"} license text for ${entryName}`}
      onClick={onToggle}
      className="self-start border border-[#e5e5e5]/20 px-4 py-1.5 font-mono text-label tracking-normal lowercase text-[#b2b2b2] hover:text-[#f5f5f5] hover:border-[#e5e5e5]/40 transition-colors duration-150 cursor-pointer rounded-none outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2"
    >
      [ {expanded ? "hide license" : "show license"} ]
    </button>
  );
}

/**
 * Family label for a multi-package group: the shared package prefix when one
 * exists ("d3-color", "d3-drag" → "d3"; "@tauri-apps/api", … → "@tauri-apps"),
 * otherwise a fallback derived from the shared license badge.
 */
function groupTitle(group: LicenseGroup): string {
  if (group.packages.length < 2) {
    return group.packages[0]?.name ?? group.license;
  }
  const prefix = sharedPackagePrefix(group.packages.map((pkg) => pkg.name));
  return prefix ? `${prefix} modules` : `${group.license} group`;
}

function sharedPackagePrefix(names: string[]): string | null {
  const segmentOf = (name: string) => (name.startsWith("@") ? name.split("/")[0] : name.split("-")[0]);
  const first = segmentOf(names[0]);
  return names.every((name) => segmentOf(name) === first) ? first : null;
}

function previewLine(text: string): string {
  return text.split("\n").find((line) => line.trim().length > 0) ?? "";
}
