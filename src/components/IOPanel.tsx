import { useEffect, useRef, useState } from "react";
import { SlidersHorizontal } from "lucide-react";
import type { Telemetry } from "../types";

interface IOPanelProps {
  telemetry: Telemetry;
  inputGain: number;
  outputGain: number;
  onGainChange: (type: "input" | "output", value: number) => void;
  isCollapsed?: boolean;
  onExpandSection?: () => void;
}

export function IOPanel({
  telemetry,
  inputGain,
  outputGain,
  onGainChange,
  isCollapsed = false,
  onExpandSection,
}: IOPanelProps) {
  const [inClipped, setInClipped] = useState(false);
  const [outClipped, setOutClipped] = useState(false);

  // DOM refs for direct manipulation (high performance 60fps updates)
  const inPeakLRef = useRef<HTMLDivElement>(null);
  const inPeakRRef = useRef<HTMLDivElement>(null);
  const inRmsLRef = useRef<HTMLDivElement>(null);
  const inRmsRRef = useRef<HTMLDivElement>(null);
  const inPeakHoldLRef = useRef<HTMLDivElement>(null);
  const inPeakHoldRRef = useRef<HTMLDivElement>(null);

  const outPeakLRef = useRef<HTMLDivElement>(null);
  const outPeakRRef = useRef<HTMLDivElement>(null);
  const outRmsLRef = useRef<HTMLDivElement>(null);
  const outRmsRRef = useRef<HTMLDivElement>(null);
  const outPeakHoldLRef = useRef<HTMLDivElement>(null);
  const outPeakHoldRRef = useRef<HTMLDivElement>(null);

  // Rail mode mini meter refs
  const railMeterLRef = useRef<HTMLDivElement>(null);
  const railMeterRRef = useRef<HTMLDivElement>(null);

  // Animation values stored in ref to avoid triggering React re-renders
  const animState = useRef({
    inPeakL: -60,
    inPeakR: -60,
    inRmsL: -60,
    inRmsR: -60,
    inPeakHoldL: -60,
    inPeakHoldR: -60,
    inPeakHoldTimeL: 0,
    inPeakHoldTimeR: 0,

    outPeakL: -60,
    outPeakR: -60,
    outRmsL: -60,
    outRmsR: -60,
    outPeakHoldL: -60,
    outPeakHoldR: -60,
    outPeakHoldTimeL: 0,
    outPeakHoldTimeR: 0,

    targetInPeakL: -60,
    targetInPeakR: -60,
    targetInRmsL: -60,
    targetInRmsR: -60,
    targetOutPeakL: -60,
    targetOutPeakR: -60,
    targetOutRmsL: -60,
    targetOutRmsR: -60,
  });


  const ampToDb = (amp: number) => {
    if (amp <= 0.001) return -60;
    return Math.max(-60, Math.min(12, 20 * Math.log10(amp)));
  };


  useEffect(() => {
    const s = animState.current;

    s.targetInPeakL = ampToDb(telemetry.in_peak_l ?? 0);
    s.targetInPeakR = ampToDb(telemetry.in_peak_r ?? 0);
    s.targetInRmsL = ampToDb(telemetry.in_rms_l ?? 0);
    s.targetInRmsR = ampToDb(telemetry.in_rms_r ?? 0);

    s.targetOutPeakL = ampToDb(telemetry.out_peak_l ?? 0);
    s.targetOutPeakR = ampToDb(telemetry.out_peak_r ?? 0);
    s.targetOutRmsL = ampToDb(telemetry.out_rms_l ?? 0);
    s.targetOutRmsR = ampToDb(telemetry.out_rms_r ?? 0);

    // Latch clip indicators if peak >= 1.0 (0 dBFS)
    if ((telemetry.in_peak_l ?? 0) >= 1.0 || (telemetry.in_peak_r ?? 0) >= 1.0) {
      setInClipped(true);
    }
    if ((telemetry.out_peak_l ?? 0) >= 1.0 || (telemetry.out_peak_r ?? 0) >= 1.0) {
      setOutClipped(true);
    }
  }, [telemetry]);


  useEffect(() => {
    let lastTime = performance.now();
    let animFrameId: number;

    const dbToPercent = (db: number): number => {
      if (db <= -60) return 0;
      if (db >= 12) return 100;
      // Linear scale from -60 dB to +12 dB
      return ((db + 60) / 72) * 100;
    };

    const updateMeters = () => {
      const now = performance.now();
      const dt = (now - lastTime) / 1000; // in seconds
      lastTime = now;

      const s = animState.current;


      const peakDecayRate = 25; // dB per second
      const rmsDecayRate = 35;  // dB per second
      const holdDecayRate = 12; // dB per second
      const holdTimeMs = 1200;  // Hold for 1.2s before decaying peak marker

      const processChannel = (
        current: number,
        target: number,
        decayRate: number,
        holdVal: number,
        holdTime: number
      ) => {
        let newCurrent = current;
        if (target > current) {
          newCurrent = target; // Fast attack
        } else {
          newCurrent = Math.max(-60, current - decayRate * dt); // Controlled release
        }

        let newHold = holdVal;
        let newHoldTime = holdTime;
        if (target >= holdVal) {
          newHold = target;
          newHoldTime = now;
        } else {
          if (now - holdTime > holdTimeMs) {
            newHold = Math.max(-60, holdVal - holdDecayRate * dt);
          }
        }

        return { val: newCurrent, hold: newHold, holdTime: newHoldTime };
      };


      const inL = processChannel(s.inPeakL, s.targetInPeakL, peakDecayRate, s.inPeakHoldL, s.inPeakHoldTimeL);
      s.inPeakL = inL.val; s.inPeakHoldL = inL.hold; s.inPeakHoldTimeL = inL.holdTime;

      const inR = processChannel(s.inPeakR, s.targetInPeakR, peakDecayRate, s.inPeakHoldR, s.inPeakHoldTimeR);
      s.inPeakR = inR.val; s.inPeakHoldR = inR.hold; s.inPeakHoldTimeR = inR.holdTime;

      s.inRmsL = s.targetInRmsL > s.inRmsL ? s.targetInRmsL : Math.max(-60, s.inRmsL - rmsDecayRate * dt);
      s.inRmsR = s.targetInRmsR > s.inRmsR ? s.targetInRmsR : Math.max(-60, s.inRmsR - rmsDecayRate * dt);


      const outL = processChannel(s.outPeakL, s.targetOutPeakL, peakDecayRate, s.outPeakHoldL, s.outPeakHoldTimeL);
      s.outPeakL = outL.val; s.outPeakHoldL = outL.hold; s.outPeakHoldTimeL = outL.holdTime;

      const outR = processChannel(s.outPeakR, s.targetOutPeakR, peakDecayRate, s.outPeakHoldR, s.outPeakHoldTimeR);
      s.outPeakR = outR.val; s.outPeakHoldR = outR.hold; s.outPeakHoldTimeR = outR.holdTime;

      s.outRmsL = s.targetOutRmsL > s.outRmsL ? s.targetOutRmsL : Math.max(-60, s.outRmsL - rmsDecayRate * dt);
      s.outRmsR = s.targetOutRmsR > s.outRmsR ? s.targetOutRmsR : Math.max(-60, s.outRmsR - rmsDecayRate * dt);

      // Update DOM heights directly to prevent React rendering overhead
      if (inPeakLRef.current) inPeakLRef.current.style.height = `${dbToPercent(s.inPeakL)}%`;
      if (inPeakRRef.current) inPeakRRef.current.style.height = `${dbToPercent(s.inPeakR)}%`;
      if (inRmsLRef.current) inRmsLRef.current.style.height = `${dbToPercent(s.inRmsL)}%`;
      if (inRmsRRef.current) inRmsRRef.current.style.height = `${dbToPercent(s.inRmsR)}%`;
      if (inPeakHoldLRef.current) inPeakHoldLRef.current.style.bottom = `${dbToPercent(s.inPeakHoldL)}%`;
      if (inPeakHoldRRef.current) inPeakHoldRRef.current.style.bottom = `${dbToPercent(s.inPeakHoldR)}%`;

      if (outPeakLRef.current) outPeakLRef.current.style.height = `${dbToPercent(s.outPeakL)}%`;
      if (outPeakRRef.current) outPeakRRef.current.style.height = `${dbToPercent(s.outPeakR)}%`;
      if (outRmsLRef.current) outRmsLRef.current.style.height = `${dbToPercent(s.outRmsL)}%`;
      if (outRmsRRef.current) outRmsRRef.current.style.height = `${dbToPercent(s.outRmsR)}%`;
      if (outPeakHoldLRef.current) outPeakHoldLRef.current.style.bottom = `${dbToPercent(s.outPeakHoldL)}%`;
      if (outPeakHoldRRef.current) outPeakHoldRRef.current.style.bottom = `${dbToPercent(s.outPeakHoldR)}%`;


      if (railMeterLRef.current) railMeterLRef.current.style.height = `${dbToPercent(s.inRmsL)}%`;
      if (railMeterRRef.current) railMeterRRef.current.style.height = `${dbToPercent(s.inRmsR)}%`;

      animFrameId = requestAnimationFrame(updateMeters);
    };

    animFrameId = requestAnimationFrame(updateMeters);
    return () => cancelAnimationFrame(animFrameId);
  }, []);

  const formatDb = (db: number) => {
    if (db <= -60) return "-∞ dB";
    return `${db > 0 ? "+" : ""}${db.toFixed(1)} dB`;
  };

  if (isCollapsed) {
    return (
      <div className="rail-btn-group relative flex justify-center">
        <button
          onClick={onExpandSection}
          className="p-3 hover:bg-secondary text-muted-foreground hover:text-foreground rounded-xl transition-all duration-150 cursor-pointer flex flex-col items-center gap-1.5 shrink-0"
        >
          <SlidersHorizontal className="h-5 w-5" />

          <div className="flex gap-[2px] h-3 w-5 bg-black/20 rounded-[1px] p-[0.5px] items-end justify-center overflow-hidden">
            <div className="h-full w-1.5 bg-neutral-800 dark:bg-neutral-900 rounded-[0.5px] overflow-hidden relative">
              <div
                ref={railMeterLRef}
                className="absolute bottom-0 left-0 right-0 w-full bg-emerald-500 transition-[height] duration-75"
                style={{ height: "0%" }}
              />
            </div>
            <div className="h-full w-1.5 bg-neutral-800 dark:bg-neutral-900 rounded-[0.5px] overflow-hidden relative">
              <div
                ref={railMeterRRef}
                className="absolute bottom-0 left-0 right-0 w-full bg-emerald-500 transition-[height] duration-75"
                style={{ height: "0%" }}
              />
            </div>
          </div>
        </button>
        <div className="rail-tooltip bg-popover text-popover-foreground border border-border text-xs px-2.5 py-1.5 rounded-lg shadow-md font-semibold">
          Master I/O Gain & Meters (In: <span className="font-mono">{formatDb(inputGain)}</span> / Out: <span className="font-mono">{formatDb(outputGain)}</span>)
        </div>
      </div>
    );
  }

  return (
    <div className="p-4 border-b border-border flex flex-col gap-3">
      <h3 className="text-xs font-semibold text-muted-foreground uppercase tracking-wider">Master I/O & Gain</h3>
      <div className="grid grid-cols-2 gap-4">
        {/* INPUT CHANNEL SECTION */}
        <div className="bg-secondary/20 border border-border/80 rounded-xl p-3 flex flex-col items-center gap-3">
          <div className="flex items-center justify-between w-full">
            <span className="text-[10px] font-bold text-muted-foreground uppercase tracking-wide">INPUT</span>
            <button
              onClick={() => setInClipped(false)}
              className={`w-4 h-2 rounded-xs cursor-pointer transition-all duration-150 outline-none ${
                inClipped
                  ? "bg-rose-500 shadow-[0_0_8px_rgba(244,63,94,0.6)] animate-pulse"
                  : "bg-neutral-850 hover:bg-neutral-800"
              }`}
              title={inClipped ? "Input Clipped! Click to reset indicator" : "Input Clip Status"}
            />
          </div>

          <div className="flex items-center justify-between gap-2.5 h-36 w-full">

            <div className="relative w-8 h-32 flex items-center justify-center">
              <div className="absolute top-0 bottom-0 w-[3px] bg-secondary rounded-full border border-border/40 pointer-events-none" />
              <input
                type="range"
                min={-60}
                max={12}
                step={0.1}
                value={inputGain}
                onChange={(e) => onGainChange("input", parseFloat(e.target.value))}
                onDoubleClick={() => onGainChange("input", 0)}
                className="absolute w-32 h-8 appearance-none bg-transparent -rotate-90 origin-center cursor-ns-resize z-20 focus:outline-none
                  [&::-webkit-slider-runnable-track]:appearance-none
                  [&::-webkit-slider-runnable-track]:bg-transparent
                  [&::-webkit-slider-thumb]:appearance-none
                  [&::-webkit-slider-thumb]:w-[10px]
                  [&::-webkit-slider-thumb]:h-[22px]
                  [&::-webkit-slider-thumb]:bg-blue-500
                  [&::-webkit-slider-thumb]:border
                  [&::-webkit-slider-thumb]:border-blue-400/80
                  [&::-webkit-slider-thumb]:rounded-sm
                  [&::-webkit-slider-thumb]:shadow-[0_2px_4px_rgba(0,0,0,0.3)]
                  [&::-webkit-slider-thumb]:hover:bg-blue-400
                  [&::-webkit-slider-thumb]:active:scale-95
                  [&::-webkit-slider-thumb]:transition-all"
                title="Input Gain (Double-click to reset)"
              />
            </div>


            <div className="flex gap-1 h-32 relative flex-1 justify-center items-end bg-black/10 dark:bg-black/25 rounded-md p-1 border border-border/20">

              <div className="relative h-full w-2.5 bg-black/20 dark:bg-black/45 rounded-xs overflow-hidden">

                <div ref={inRmsLRef} className="absolute bottom-0 left-0 right-0 w-full overflow-hidden" style={{ height: "0%" }}>
                  <div
                    className="absolute bottom-0 left-0 right-0 w-full opacity-60"
                    style={{
                      height: "128px",
                      background: "linear-gradient(to top, #10b981 0%, #10b981 66.7%, #f59e0b 83.3%, #ef4444 100%)",
                    }}
                  />
                </div>

                <div ref={inPeakLRef} className="absolute bottom-0 left-[25%] right-[25%] w-[50%] overflow-hidden" style={{ height: "0%" }}>
                  <div
                    className="absolute bottom-0 left-0 right-0 w-full"
                    style={{
                      height: "128px",
                      background: "linear-gradient(to top, #34d399 0%, #34d399 66.7%, #fbbf24 83.3%, #f87171 100%)",
                    }}
                  />
                </div>

                <div
                  ref={inPeakHoldLRef}
                  className="absolute left-0 right-0 h-[2px] bg-white pointer-events-none z-10 shadow-[0_1px_2px_rgba(255,255,255,0.7)]"
                  style={{ bottom: "0%" }}
                />
              </div>


              <div className="relative h-full w-2.5 bg-black/20 dark:bg-black/45 rounded-xs overflow-hidden">

                <div ref={inRmsRRef} className="absolute bottom-0 left-0 right-0 w-full overflow-hidden" style={{ height: "0%" }}>
                  <div
                    className="absolute bottom-0 left-0 right-0 w-full opacity-60"
                    style={{
                      height: "128px",
                      background: "linear-gradient(to top, #10b981 0%, #10b981 66.7%, #f59e0b 83.3%, #ef4444 100%)",
                    }}
                  />
                </div>

                <div ref={inPeakRRef} className="absolute bottom-0 left-[25%] right-[25%] w-[50%] overflow-hidden" style={{ height: "0%" }}>
                  <div
                    className="absolute bottom-0 left-0 right-0 w-full"
                    style={{
                      height: "128px",
                      background: "linear-gradient(to top, #34d399 0%, #34d399 66.7%, #fbbf24 83.3%, #f87171 100%)",
                    }}
                  />
                </div>

                <div
                  ref={inPeakHoldRRef}
                  className="absolute left-0 right-0 h-[2px] bg-white pointer-events-none z-10 shadow-[0_1px_2px_rgba(255,255,255,0.7)]"
                  style={{ bottom: "0%" }}
                />
              </div>
            </div>


            <div className="relative w-6 h-32 text-[8px] font-mono text-muted-foreground/60 select-none">
              <span className="absolute right-0 -translate-y-1/2" style={{ bottom: "100%" }}>+12</span>
              <span className="absolute right-0 -translate-y-1/2" style={{ bottom: "83.3%" }}>0</span>
              <span className="absolute right-0 -translate-y-1/2" style={{ bottom: "66.7%" }}>-12</span>
              <span className="absolute right-0 -translate-y-1/2" style={{ bottom: "50.0%" }}>-24</span>
              <span className="absolute right-0 -translate-y-1/2" style={{ bottom: "27.8%" }}>-40</span>
              <span className="absolute right-0 -translate-y-1/2 text-muted-foreground/30" style={{ bottom: "0%" }}>-60</span>
            </div>
          </div>

          <div
            onClick={() => onGainChange("input", 0)}
            className="text-[10px] font-mono font-semibold text-muted-foreground hover:text-foreground cursor-pointer transition select-none tracking-tight"
            title="Double-click fader or click here to reset to unity"
          >
            {formatDb(inputGain)}
          </div>
        </div>

        {/* OUTPUT CHANNEL SECTION */}
        <div className="bg-secondary/20 border border-border/80 rounded-xl p-3 flex flex-col items-center gap-3">
          <div className="flex items-center justify-between w-full">
            <span className="text-[10px] font-bold text-muted-foreground uppercase tracking-wide">OUTPUT</span>
            <button
              onClick={() => setOutClipped(false)}
              className={`w-4 h-2 rounded-xs cursor-pointer transition-all duration-150 outline-none ${
                outClipped
                  ? "bg-rose-500 shadow-[0_0_8px_rgba(244,63,94,0.6)] animate-pulse"
                  : "bg-neutral-850 hover:bg-neutral-800"
              }`}
              title={outClipped ? "Output Clipped! Click to reset indicator" : "Output Clip Status"}
            />
          </div>

          <div className="flex items-center justify-between gap-2.5 h-36 w-full">

            <div className="relative w-8 h-32 flex items-center justify-center">
              <div className="absolute top-0 bottom-0 w-[3px] bg-secondary rounded-full border border-border/40 pointer-events-none" />
              <input
                type="range"
                min={-60}
                max={12}
                step={0.1}
                value={outputGain}
                onChange={(e) => onGainChange("output", parseFloat(e.target.value))}
                onDoubleClick={() => onGainChange("output", 0)}
                className="absolute w-32 h-8 appearance-none bg-transparent -rotate-90 origin-center cursor-ns-resize z-20 focus:outline-none
                  [&::-webkit-slider-runnable-track]:appearance-none
                  [&::-webkit-slider-runnable-track]:bg-transparent
                  [&::-webkit-slider-thumb]:appearance-none
                  [&::-webkit-slider-thumb]:w-[10px]
                  [&::-webkit-slider-thumb]:h-[22px]
                  [&::-webkit-slider-thumb]:bg-blue-500
                  [&::-webkit-slider-thumb]:border
                  [&::-webkit-slider-thumb]:border-blue-400/80
                  [&::-webkit-slider-thumb]:rounded-sm
                  [&::-webkit-slider-thumb]:shadow-[0_2px_4px_rgba(0,0,0,0.3)]
                  [&::-webkit-slider-thumb]:hover:bg-blue-400
                  [&::-webkit-slider-thumb]:active:scale-95
                  [&::-webkit-slider-thumb]:transition-all"
                title="Output Gain (Double-click to reset)"
              />
            </div>


            <div className="flex gap-1 h-32 relative flex-1 justify-center items-end bg-black/10 dark:bg-black/25 rounded-md p-1 border border-border/20">

              <div className="relative h-full w-2.5 bg-black/20 dark:bg-black/45 rounded-xs overflow-hidden">

                <div ref={outRmsLRef} className="absolute bottom-0 left-0 right-0 w-full overflow-hidden" style={{ height: "0%" }}>
                  <div
                    className="absolute bottom-0 left-0 right-0 w-full opacity-60"
                    style={{
                      height: "128px",
                      background: "linear-gradient(to top, #10b981 0%, #10b981 66.7%, #f59e0b 83.3%, #ef4444 100%)",
                    }}
                  />
                </div>

                <div ref={outPeakLRef} className="absolute bottom-0 left-[25%] right-[25%] w-[50%] overflow-hidden" style={{ height: "0%" }}>
                  <div
                    className="absolute bottom-0 left-0 right-0 w-full"
                    style={{
                      height: "128px",
                      background: "linear-gradient(to top, #34d399 0%, #34d399 66.7%, #fbbf24 83.3%, #f87171 100%)",
                    }}
                  />
                </div>

                <div
                  ref={outPeakHoldLRef}
                  className="absolute left-0 right-0 h-[2px] bg-white pointer-events-none z-10 shadow-[0_1px_2px_rgba(255,255,255,0.7)]"
                  style={{ bottom: "0%" }}
                />
              </div>


              <div className="relative h-full w-2.5 bg-black/20 dark:bg-black/45 rounded-xs overflow-hidden">

                <div ref={outRmsRRef} className="absolute bottom-0 left-0 right-0 w-full overflow-hidden" style={{ height: "0%" }}>
                  <div
                    className="absolute bottom-0 left-0 right-0 w-full opacity-60"
                    style={{
                      height: "128px",
                      background: "linear-gradient(to top, #10b981 0%, #10b981 66.7%, #f59e0b 83.3%, #ef4444 100%)",
                    }}
                  />
                </div>

                <div ref={outPeakRRef} className="absolute bottom-0 left-[25%] right-[25%] w-[50%] overflow-hidden" style={{ height: "0%" }}>
                  <div
                    className="absolute bottom-0 left-0 right-0 w-full"
                    style={{
                      height: "128px",
                      background: "linear-gradient(to top, #34d399 0%, #34d399 66.7%, #fbbf24 83.3%, #f87171 100%)",
                    }}
                  />
                </div>

                <div
                  ref={outPeakHoldRRef}
                  className="absolute left-0 right-0 h-[2px] bg-white pointer-events-none z-10 shadow-[0_1px_2px_rgba(255,255,255,0.7)]"
                  style={{ bottom: "0%" }}
                />
              </div>
            </div>


            <div className="relative w-6 h-32 text-[8px] font-mono text-muted-foreground/60 select-none">
              <span className="absolute right-0 -translate-y-1/2" style={{ bottom: "100%" }}>+12</span>
              <span className="absolute right-0 -translate-y-1/2" style={{ bottom: "83.3%" }}>0</span>
              <span className="absolute right-0 -translate-y-1/2" style={{ bottom: "66.7%" }}>-12</span>
              <span className="absolute right-0 -translate-y-1/2" style={{ bottom: "50.0%" }}>-24</span>
              <span className="absolute right-0 -translate-y-1/2" style={{ bottom: "27.8%" }}>-40</span>
              <span className="absolute right-0 -translate-y-1/2 text-muted-foreground/30" style={{ bottom: "0%" }}>-60</span>
            </div>
          </div>

          <div
            onClick={() => onGainChange("output", 0)}
            className="text-[10px] font-mono font-semibold text-muted-foreground hover:text-foreground cursor-pointer transition select-none tracking-tight"
            title="Double-click fader or click here to reset to unity"
          >
            {formatDb(outputGain)}
          </div>
        </div>
      </div>
    </div>
  );
}
