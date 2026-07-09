import { createPortal } from "react-dom";

interface TutorialViewfinderProps {
  rect: { x: number; y: number; width: number; height: number } | null;
  missing?: boolean;
}

export function TutorialViewfinder({ rect, missing }: TutorialViewfinderProps) {
  if (!rect || missing) return null;

  return createPortal(
    <div className="tutorial-overlay fixed inset-0 pointer-events-none z-[120]">
      {/* Soft dim background mask using clipPath so it doesn't intercept pointer events */}
      <div
        className="fixed inset-0 bg-[#0a090d]/30 transition-opacity duration-300 pointer-events-none"
        style={{
          clipPath: `polygon(
            0% 0%, 0% 100%, 
            ${rect.x}px 100%, 
            ${rect.x}px ${rect.y}px, 
            ${rect.x + rect.width}px ${rect.y}px, 
            ${rect.x + rect.width}px ${rect.y + rect.height}px, 
            ${rect.x}px ${rect.y + rect.height}px, 
            ${rect.x}px 100%, 
            100% 100%, 100% 0%
          )`,
        }}
      />

      {/* Viewfinder Target box */}
      <div
        className="fixed tutorial-viewfinder-box"
        style={{
          left: `${rect.x}px`,
          top: `${rect.y}px`,
          width: `${rect.width}px`,
          height: `${rect.height}px`,
        }}
      >
        {/* Dashed outer border — pulse disabled under prefers-reduced-motion via CSS */}
        <div className="absolute inset-0 border border-dashed border-te-orange/60 animate-viewfinder-pulse" />

        {/* Corner crop marks */}
        <div className="absolute -top-[1px] -left-[1px] w-2.5 h-2.5 border-t border-l border-te-orange" />
        <div className="absolute -top-[1px] -right-[1px] w-2.5 h-2.5 border-t border-r border-te-orange" />
        <div className="absolute -bottom-[1px] -left-[1px] w-2.5 h-2.5 border-b border-l border-te-orange" />
        <div className="absolute -bottom-[1px] -right-[1px] w-2.5 h-2.5 border-b border-r border-te-orange" />
      </div>
    </div>,
    document.body
  );
}
