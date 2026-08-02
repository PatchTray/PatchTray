import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

type GainKind = "input" | "output";

function readStoredGain(key: string): number {
  const parsed = Number.parseFloat(localStorage.getItem(key) ?? "");
  return Number.isFinite(parsed) ? parsed : 0;
}

export function useGainControls(engineRunning: boolean) {
  const [inputGain, setInputGain] = useState(() => readStoredGain("inputGain"));
  const [outputGain, setOutputGain] = useState(() => readStoredGain("outputGain"));
  const gainsRef = useRef({ input: inputGain, output: outputGain });
  const lastSentGain = useRef({ input: 0, output: 0, time: 0 });
  const pendingGainTimeout = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    gainsRef.current.input = inputGain;
    localStorage.setItem("inputGain", inputGain.toString());
  }, [inputGain]);

  useEffect(() => {
    gainsRef.current.output = outputGain;
    localStorage.setItem("outputGain", outputGain.toString());
  }, [outputGain]);

  const applyGainThrottled = useCallback((input: number, output: number, force = false) => {
    const timeSinceLast = Date.now() - lastSentGain.current.time;
    const apply = () => {
      lastSentGain.current = { input, output, time: Date.now() };
      if (pendingGainTimeout.current) {
        clearTimeout(pendingGainTimeout.current);
        pendingGainTimeout.current = null;
      }
      void invoke("set_gain", {
        inputGainDb: input,
        outputGainDb: output,
      }).catch((error) => { console.error("Failed to set gain:", error); });
    };

    if (force || timeSinceLast >= 50) {
      apply();
    } else {
      if (pendingGainTimeout.current) clearTimeout(pendingGainTimeout.current);
      pendingGainTimeout.current = setTimeout(apply, 50 - timeSinceLast);
    }
  }, []);

  const handleGainChange = useCallback((type: GainKind, value: number) => {
    const next = { ...gainsRef.current, [type]: value };
    gainsRef.current = next;
    if (type === "input") setInputGain(value);
    else setOutputGain(value);
    applyGainThrottled(next.input, next.output);
  }, [applyGainThrottled]);

  useEffect(() => {
    if (engineRunning) {
      applyGainThrottled(gainsRef.current.input, gainsRef.current.output, true);
    }
  }, [applyGainThrottled, engineRunning]);

  useEffect(() => () => {
    if (pendingGainTimeout.current) clearTimeout(pendingGainTimeout.current);
  }, []);

  return { inputGain, outputGain, handleGainChange };
}
