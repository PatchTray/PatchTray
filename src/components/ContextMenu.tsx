import { useEffect, useRef, useState, type SyntheticEvent } from "react";

export interface ContextMenuItem {
  label?: string;
  onClick?: () => void;
  disabled?: boolean;
  danger?: boolean;
  shortcut?: string;
  isHeader?: boolean;
  isDivider?: boolean;
  submenu?: ContextMenuItem[];
  dataTour?: string;
}

interface ContextMenuProps {
  x: number;
  y: number;
  items: ContextMenuItem[];
  onClose: () => void;
}

export function ContextMenu({ x, y, items, onClose }: ContextMenuProps) {
  const menuRef = useRef<HTMLDivElement>(null);
  const [coords, setCoords] = useState({ x, y });
  const [hoveredIndex, setHoveredIndex] = useState<number | null>(null);

  useEffect(() => {
    if (menuRef.current) {
      const rect = menuRef.current.getBoundingClientRect();
      let nextX = x;
      let nextY = y;

      if (x + rect.width > window.innerWidth) {
        nextX = window.innerWidth - rect.width - 4;
      }
      if (y + rect.height > window.innerHeight) {
        nextY = window.innerHeight - rect.height - 4;
      }

      setCoords({ x: Math.max(0, nextX), y: Math.max(0, nextY) });
    }
  }, [x, y, items]);

  useEffect(() => {
    const handleOutsideClick = (e: PointerEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
        onClose();
      }
    };

    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        onClose();
      }
    };

    document.addEventListener("pointerdown", handleOutsideClick);
    document.addEventListener("keydown", handleKeyDown);

    return () => {
      document.removeEventListener("pointerdown", handleOutsideClick);
      document.removeEventListener("keydown", handleKeyDown);
    };
  }, [onClose]);

  const stopPropagation = (e: SyntheticEvent) => {
    e.stopPropagation();
  };

  return (
    <div
      ref={menuRef}
      style={{
        position: "fixed",
        left: coords.x,
        top: coords.y,
        zIndex: 9999,
      }}
      className="te-menu-enter flex min-w-[160px] select-none flex-col border border-[#e5e5e5]/15 bg-[#0a090d] py-1 font-mono text-[9px] lowercase tracking-[0.08em] text-[#b2b2b2]"
      onClick={stopPropagation}
      onContextMenu={(e) => {
        e.preventDefault();
        stopPropagation(e);
      }}
      onMouseDown={stopPropagation}
      onPointerDown={stopPropagation}
    >
      {items.map((item, index) => {
        if (item.isDivider) {
          return <div key={index} className="h-[1px] bg-[#e5e5e5]/10 my-1" />;
        }

        if (item.isHeader) {
          return (
            <div
              key={index}
              className="mb-1 cursor-default select-none border-b border-[#e5e5e5]/5 bg-[#0f0e12] px-3 py-1 text-[8px] lowercase tracking-[0.1em] text-[#ff6600]"
            >
              {item.label}
            </div>
          );
        }

        const hasSubmenu = item.submenu && item.submenu.length > 0;
        const isHovered = hoveredIndex === index;

        return (
          <div
            key={index}
            className="relative"
            onMouseEnter={() => { setHoveredIndex(index); }}
            onMouseLeave={() => { setHoveredIndex(null); }}
          >
            <button
              disabled={item.disabled}
              data-tour={item.dataTour}
              onClick={() => {
                if (!item.disabled && item.onClick) {
                  item.onClick();
                  onClose();
                }
              }}
              className={`w-full text-left px-3 py-1.5 flex items-center justify-between transition-colors outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] cursor-pointer ${
                item.disabled
                  ? "cursor-not-allowed text-[#444444] opacity-60"
                  : item.danger
                  ? "text-[#ef4444] hover:bg-[#ff6600] hover:text-black"
                  : "text-[#b2b2b2] hover:bg-[#ff6600] hover:text-black"
              }`}
            >
              <span>{item.label}</span>
              {item.shortcut && (
                <span className="ml-4 text-[8px] opacity-50">
                  {item.shortcut}
                </span>
              )}
              {hasSubmenu && <span className="ml-2 font-sans font-semibold">▶</span>}
            </button>

            {hasSubmenu && isHovered && (
              <SubMenu items={item.submenu!} onClose={onClose} parentX={coords.x} />
            )}
          </div>
        );
      })}
    </div>
  );
}

interface SubMenuProps {
  items: ContextMenuItem[];
  onClose: () => void;
  parentX: number;
}

function SubMenu({ items, onClose, parentX }: SubMenuProps) {
  const submenuRef = useRef<HTMLDivElement>(null);
  const [placement, setPlacement] = useState<"right" | "left">("right");

  useEffect(() => {
    if (submenuRef.current) {
      const rect = submenuRef.current.getBoundingClientRect();
      // If submenu extends past right edge, render on the left of parent item
      if (parentX + 140 + rect.width > window.innerWidth) {
        setPlacement("left");
      }
    }
  }, [parentX]);

  return (
    <div
      ref={submenuRef}
      style={{
        top: 0,
        maxHeight: "240px",
      }}
      className={`absolute z-[10000] flex min-w-[170px] max-w-[320px] select-none flex-col overflow-y-auto border border-[#e5e5e5]/15 bg-[#0a090d] py-1 font-mono text-[9px] lowercase tracking-[0.08em] text-[#b2b2b2] ${
        placement === "right" ? "left-full ml-[-1px]" : "right-full mr-[-1px]"
      }`}
    >
      {items.map((item, index) => {
        if (item.isDivider) {
          return <div key={index} className="h-[1px] bg-[#e5e5e5]/10 my-1" />;
        }

        if (item.isHeader) {
          return (
            <div
              key={index}
              className="mb-1 cursor-default select-none border-b border-[#e5e5e5]/5 bg-[#0f0e12] px-3 py-1 text-[8px] lowercase tracking-[0.1em] text-[#ff6600]"
            >
              {item.label}
            </div>
          );
        }

        return (
          <button
            key={index}
            disabled={item.disabled}
            data-tour={item.dataTour}
            onClick={() => {
              if (!item.disabled && item.onClick) {
                item.onClick();
                onClose();
              }
            }}
            className={`w-full text-left px-3 py-1.5 flex items-center justify-between transition-colors outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] cursor-pointer ${
              item.disabled
                ? "cursor-not-allowed text-[#444444] opacity-60"
                : item.danger
                ? "text-[#ef4444] hover:bg-[#ff6600] hover:text-black"
                : "text-[#b2b2b2] hover:bg-[#ff6600] hover:text-black"
            }`}
          >
            <span className="truncate pr-1">{item.label}</span>
            {item.shortcut && (
              <span className="ml-4 text-[8px] opacity-50">
                {item.shortcut}
              </span>
            )}
          </button>
        );
      })}
    </div>
  );
}
