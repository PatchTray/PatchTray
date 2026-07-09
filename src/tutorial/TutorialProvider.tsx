import React, { createContext, useContext, useReducer, ReactNode } from "react";
import { TutorialStatus, TutorialSignal } from "./signals";

export type TutorialMachineState = {
  status: TutorialStatus;
  step: number; // 1-5 when active, else 0
  targetRect: { x: number; y: number; width: number; height: number } | null;
  targetMissing: boolean;
};

export const initialTutorialState: TutorialMachineState = {
  status: "idle",
  step: 0,
  targetRect: null,
  targetMissing: false,
};

export function tutorialReducer(
  state: TutorialMachineState,
  signal: TutorialSignal
): TutorialMachineState {
  switch (signal.type) {
    case "START":
    case "REPLAY":
      return {
        ...state,
        status: "active",
        step: 1,
        targetRect: null,
        targetMissing: false,
      };

    case "OFFER":
      return {
        ...state,
        status: "offering",
        step: 0,
        targetRect: null,
        targetMissing: false,
      };

    case "PORT_SAVED":
      if (state.status !== "active") return state;
      if (state.step === 1 && signal.nodeRole === "input" && signal.channelCount >= 1) {
        return {
          ...state,
          step: 2,
          targetRect: null,
          targetMissing: false,
        };
      }
      if (state.step === 2 && signal.nodeRole === "output" && signal.channelCount >= 1) {
        return {
          ...state,
          step: 3,
          targetRect: null,
          targetMissing: false,
        };
      }
      return state;

    case "PLUGIN_ADDED":
      if (state.status === "active" && state.step === 3) {
        return {
          ...state,
          step: 4,
          targetRect: null,
          targetMissing: false,
        };
      }
      return state;

    case "ROUTE_READY":
      if (state.status === "active" && state.step === 4) {
        return {
          ...state,
          step: 5,
          targetRect: null,
          targetMissing: false,
        };
      }
      return state;

    case "PRESET_SAVED":
    case "FREE_SOFT_COMPLETE":
      if (state.status === "active" && state.step === 5) {
        return {
          ...state,
          status: "completed",
          step: 0,
          targetRect: null,
          targetMissing: false,
        };
      }
      return state;

    case "SKIP_STEP":
      if (state.status !== "active") return state;
      if (state.step === 5) {
        return {
          ...state,
          status: "completed",
          step: 0,
          targetRect: null,
          targetMissing: false,
        };
      }
      return {
        ...state,
        step: state.step + 1,
        targetRect: null,
        targetMissing: false,
      };

    case "EXIT":
      return {
        ...state,
        status: "skipped",
        step: 0,
        targetRect: null,
        targetMissing: false,
      };

    case "SET_TARGET_RECT": {
      const next = signal.rect
        ? {
            x: signal.rect.x,
            y: signal.rect.y,
            width: signal.rect.width,
            height: signal.rect.height,
          }
        : null;
      if (state.targetRect === null && next === null) return state;
      if (
        state.targetRect &&
        next &&
        state.targetRect.x === next.x &&
        state.targetRect.y === next.y &&
        state.targetRect.width === next.width &&
        state.targetRect.height === next.height
      ) {
        return state;
      }
      return {
        ...state,
        targetRect: next,
      };
    }

    case "SET_TARGET_MISSING":
      if (state.targetMissing === signal.missing) return state;
      return {
        ...state,
        targetMissing: signal.missing,
      };

    case "COMPLETE":
      return {
        ...state,
        status: "completed",
        step: 0,
        targetRect: null,
        targetMissing: false,
      };

    default:
      return state;
  }
}

export type TutorialContextType = {
  state: TutorialMachineState;
  dispatch: React.Dispatch<TutorialSignal>;
};

const TutorialContext = createContext<TutorialContextType | undefined>(undefined);

export function TutorialProvider({ children }: { children: ReactNode }) {
  const [state, dispatch] = useReducer(tutorialReducer, initialTutorialState);

  return (
    <TutorialContext.Provider value={{ state, dispatch }}>
      {children}
    </TutorialContext.Provider>
  );
}

export function useTutorial() {
  const context = useContext(TutorialContext);
  if (context === undefined) {
    throw new Error("useTutorial must be used within a TutorialProvider");
  }
  return context;
}
