import { useEffect, useRef, useState } from "react";
import { useTelemetry } from "../stores/telemetryStore";
import { ioMeterStore } from "../stores/ioMeterStore";

interface IOPanelProps {
  inputGain: number;
  outputGain: number;
  onGainChange: (type: "input" | "output", value: number) => void;
  isCollapsed?: boolean;
  isBackgrounded: boolean;
  onExpandSection?: () => void;
}

const METER_FRAME_INTERVAL_MS = 1000 / 60;

export function IOPanel({
  inputGain,
  outputGain,
  onGainChange,
  isCollapsed = false,
  isBackgrounded,
  onExpandSection,
}: IOPanelProps) {
  const [inClipped, setInClipped] = useState(false);
  const [outClipped, setOutClipped] = useState(false);
  const telemetry = useTelemetry();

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

  // Phase 4 master view: max peak/RMS over every active hardware channel.
  // Store callbacks mutate animation targets directly; React only participates
  // when a clip indicator latches.
  useEffect(() => {
    const input = ioMeterStore.subscribeAggregate("input", (value) => {
      const s = animState.current;
      s.targetInPeakL = s.targetInPeakR = ampToDb(value.peak);
      s.targetInRmsL = s.targetInRmsR = ampToDb(value.rms);
      if (value.clipped) setInClipped(true);
    });
    const output = ioMeterStore.subscribeAggregate("output", (value) => {
      const s = animState.current;
      s.targetOutPeakL = s.targetOutPeakR = ampToDb(value.peak);
      s.targetOutRmsL = s.targetOutRmsR = ampToDb(value.rms);
      if (value.clipped) setOutClipped(true);
    });
    return () => { input(); output(); };
  }, []);


  useEffect(() => {
    if (isBackgrounded) return;

    let lastPaintTime = performance.now();
    let animFrameId: number;

    const dbToPercent = (db: number): number => {
      if (db <= -60) return 0;
      if (db >= 12) return 100;
      // Linear scale from -60 dB to +12 dB
      return ((db + 60) / 72) * 100;
    };

    const updateMeters = (now: number) => {
      const elapsed = now - lastPaintTime;
      if (elapsed < METER_FRAME_INTERVAL_MS) {
        animFrameId = requestAnimationFrame(updateMeters);
        return;
      }
      const dt = Math.min(elapsed / 1000, 0.1);
      // Preserve the fractional remainder so high-refresh displays maintain a
      // stable 60 Hz cadence instead of drifting toward a lower divisor.
      lastPaintTime = now - (elapsed % METER_FRAME_INTERVAL_MS);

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


      if (railMeterLRef.current) railMeterLRef.current.style.transform = `scaleY(${dbToPercent(s.inRmsL) / 100})`;
      if (railMeterRRef.current) railMeterRRef.current.style.transform = `scaleY(${dbToPercent(s.inRmsR) / 100})`;

      animFrameId = requestAnimationFrame(updateMeters);
    };

    animFrameId = requestAnimationFrame(updateMeters);
    return () => { cancelAnimationFrame(animFrameId); };
  }, [isBackgrounded]);

  const formatDb = (db: number) => {
    if (db <= -60) return "-∞ db";
    return `${db > 0 ? "+" : ""}${db.toFixed(1)} db`;
  };

  if (isCollapsed) {
    return (
      <div className="rail-btn-group relative flex justify-center">
        <button
          onClick={onExpandSection}
          className="p-3 hover:bg-[#e5e5e5]/10 text-[#b2b2b2] hover:text-[#f5f5f5] rounded-none transition-colors duration-150 ease-[cubic-bezier(0.16,1,0.3,1)] cursor-pointer flex flex-col items-center gap-1.5 shrink-0"
        >
          <span className="font-mono text-[10px] tracking-[0.08em] lowercase select-none">i/o</span>

          <div className="flex gap-[2px] h-3 w-5 bg-black/40 p-[0.5px] items-end justify-center overflow-hidden border border-[#e5e5e5]/10 rounded-none">
            <div className="h-full w-1.5 bg-black/60 overflow-hidden relative rounded-none">
              <div
                ref={railMeterLRef}
                className="absolute bottom-0 left-0 right-0 h-full w-full origin-bottom bg-[#00ff66] transition-transform duration-75"
                style={{ transform: "scaleY(0)" }}
              />
            </div>
            <div className="h-full w-1.5 bg-black/60 overflow-hidden relative rounded-none">
              <div
                ref={railMeterRRef}
                className="absolute bottom-0 left-0 right-0 h-full w-full origin-bottom bg-[#00ff66] transition-transform duration-75"
                style={{ transform: "scaleY(0)" }}
              />
            </div>
          </div>
        </button>
        <div className="rail-tooltip bg-[#0f0e12] text-[#f5f5f5] border border-[#e5e5e5]/10 text-[9px] font-mono tracking-[0.08em] lowercase px-2.5 py-1.5 rounded-none shadow-none font-normal">
          master i/o gain & meters (in: <span>{formatDb(inputGain)}</span> / out: <span>{formatDb(outputGain)}</span>)
        </div>
      </div>
    );
  }

  return (
    <div className="p-4 border-b border-[#e5e5e5]/10">
      <div className="grid grid-cols-2 gap-4">
        {/* INPUT CHANNEL SECTION */}
        <div className="bg-[#0a090d] border border-[#e5e5e5]/10 rounded-none p-3 flex flex-col items-center gap-3">
          <div className="flex items-center justify-between w-full">
            <span className="text-[9px] font-mono tracking-[0.08em] lowercase text-[#b2b2b2]">input</span>
            <button
              onClick={() => { setInClipped(false); }}
              className={`w-3 h-3 rounded-none cursor-pointer transition-colors duration-150 ease-[cubic-bezier(0.16,1,0.3,1)] outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] ${
                inClipped
                  ? "bg-[#ef4444]"
                  : "bg-[#1a1a1a]"
              }`}
              title={inClipped ? "input clipped! click to reset indicator" : "input clip status"}
            />
          </div>

          <div className="flex items-center justify-between gap-2.5 h-36 w-full">

            <div className="relative w-8 h-32 flex items-center justify-center">
              <div className="absolute top-0 bottom-0 w-[3px] bg-[#1a1a1a] rounded-none border border-[#e5e5e5]/10 pointer-events-none" />
              <input
                type="range"
                min={-60}
                max={12}
                step={0.1}
                value={inputGain}
                onChange={(e) => onGainChange("input", parseFloat(e.target.value))}
                onDoubleClick={() => onGainChange("input", 0)}
                className="absolute w-32 h-8 appearance-none bg-transparent -rotate-90 origin-center cursor-ns-resize z-20 focus:outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]
                  [&::-webkit-slider-runnable-track]:appearance-none
                  [&::-webkit-slider-runnable-track]:bg-transparent
                  [&::-webkit-slider-thumb]:appearance-none
                  [&::-webkit-slider-thumb]:w-[10px]
                  [&::-webkit-slider-thumb]:h-[22px]
                  [&::-webkit-slider-thumb]:bg-[#ff6600]
                  [&::-webkit-slider-thumb]:border
                  [&::-webkit-slider-thumb]:border-[#ff6600]/60
                  [&::-webkit-slider-thumb]:rounded-none
                  [&::-webkit-slider-thumb]:hover:bg-[#ff8833]
                  [&::-webkit-slider-thumb]:active:scale-95
                  [&::-webkit-slider-thumb]:transition-colors
                  [&::-webkit-slider-thumb]:ease-[cubic-bezier(0.16,1,0.3,1)]"
                title="input gain (double-click to reset)"
              />
            </div>


            <div className="flex gap-1 h-32 relative flex-1 justify-center items-end bg-black/30 p-1 border border-[#e5e5e5]/10 rounded-none">

              <div className="relative h-full w-2.5 bg-black/40 rounded-none border border-[#e5e5e5]/10 overflow-hidden">

                <div ref={inRmsLRef} className="absolute bottom-0 left-0 right-0 w-full overflow-hidden" style={{ height: "0%" }}>
                  <div
                    className="absolute bottom-0 left-0 right-0 w-full opacity-40 bg-[#00ff66]"
                    style={{
                      height: "128px",
                    }}
                  />
                </div>

                <div ref={inPeakLRef} className="absolute bottom-0 left-[25%] right-[25%] w-[50%] overflow-hidden" style={{ height: "0%" }}>
                  <div
                    className="absolute bottom-0 left-0 right-0 w-full bg-[#00ff66]"
                    style={{
                      height: "128px",
                    }}
                  />
                </div>

                <div
                  ref={inPeakHoldLRef}
                  className="absolute left-0 right-0 h-[2px] bg-white pointer-events-none z-10"
                  style={{ bottom: "0%" }}
                />
              </div>


              <div className="relative h-full w-2.5 bg-black/40 rounded-none border border-[#e5e5e5]/10 overflow-hidden">

                <div ref={inRmsRRef} className="absolute bottom-0 left-0 right-0 w-full overflow-hidden" style={{ height: "0%" }}>
                  <div
                    className="absolute bottom-0 left-0 right-0 w-full opacity-40 bg-[#00ff66]"
                    style={{
                      height: "128px",
                    }}
                  />
                </div>

                <div ref={inPeakRRef} className="absolute bottom-0 left-[25%] right-[25%] w-[50%] overflow-hidden" style={{ height: "0%" }}>
                  <div
                    className="absolute bottom-0 left-0 right-0 w-full bg-[#00ff66]"
                    style={{
                      height: "128px",
                    }}
                  />
                </div>

                <div
                  ref={inPeakHoldRRef}
                  className="absolute left-0 right-0 h-[2px] bg-white pointer-events-none z-10"
                  style={{ bottom: "0%" }}
                />
              </div>
            </div>


            <div className="relative w-6 h-32 text-[8px] font-mono text-[#b2b2b2]/60 select-none tracking-[0.08em] lowercase">
              <span className="absolute right-0 -translate-y-1/2" style={{ bottom: "100%" }}>+12</span>
              <span className="absolute right-0 -translate-y-1/2" style={{ bottom: "83.3%" }}>0</span>
              <span className="absolute right-0 -translate-y-1/2" style={{ bottom: "66.7%" }}>-12</span>
              <span className="absolute right-0 -translate-y-1/2" style={{ bottom: "50.0%" }}>-24</span>
              <span className="absolute right-0 -translate-y-1/2" style={{ bottom: "27.8%" }}>-40</span>
              <span className="absolute right-0 -translate-y-1/2 text-[#b2b2b2]/30" style={{ bottom: "0%" }}>-60</span>
            </div>
          </div>

          <div
            onClick={() => onGainChange("input", 0)}
            onKeyDown={(e) => {
              if (e.key === "Enter" || e.key === " ") {
                e.preventDefault();
                onGainChange("input", 0);
              }
            }}
            tabIndex={0}
            className="text-[10px] font-mono font-semibold text-[#b2b2b2] hover:text-[#f5f5f5] cursor-pointer transition-colors duration-150 ease-[cubic-bezier(0.16,1,0.3,1)] select-none tracking-[0.08em] lowercase focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
            title="double-click fader or click here to reset to unity"
          >
            {formatDb(inputGain)}
          </div>
        </div>

        {/* OUTPUT CHANNEL SECTION */}
        <div className="bg-[#0a090d] border border-[#e5e5e5]/10 rounded-none p-3 flex flex-col items-center gap-3">
          <div className="flex items-center justify-between w-full">
            <span className="text-[9px] font-mono tracking-[0.08em] lowercase text-[#b2b2b2]">output</span>
            <button
              onClick={() => { setOutClipped(false); }}
              className={`w-3 h-3 rounded-none cursor-pointer transition-colors duration-150 ease-[cubic-bezier(0.16,1,0.3,1)] outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] ${
                outClipped
                  ? "bg-[#ef4444]"
                  : "bg-[#1a1a1a]"
              }`}
              title={outClipped ? "output clipped! click to reset indicator" : "output clip status"}
            />
          </div>

          <div className="flex items-center justify-between gap-2.5 h-36 w-full">

            <div className="relative w-8 h-32 flex items-center justify-center">
              <div className="absolute top-0 bottom-0 w-[3px] bg-[#1a1a1a] rounded-none border border-[#e5e5e5]/10 pointer-events-none" />
              <input
                type="range"
                min={-60}
                max={12}
                step={0.1}
                value={outputGain}
                onChange={(e) => onGainChange("output", parseFloat(e.target.value))}
                onDoubleClick={() => onGainChange("output", 0)}
                className="absolute w-32 h-8 appearance-none bg-transparent -rotate-90 origin-center cursor-ns-resize z-20 focus:outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]
                  [&::-webkit-slider-runnable-track]:appearance-none
                  [&::-webkit-slider-runnable-track]:bg-transparent
                  [&::-webkit-slider-thumb]:appearance-none
                  [&::-webkit-slider-thumb]:w-[10px]
                  [&::-webkit-slider-thumb]:h-[22px]
                  [&::-webkit-slider-thumb]:bg-[#ff6600]
                  [&::-webkit-slider-thumb]:border
                  [&::-webkit-slider-thumb]:border-[#ff6600]/60
                  [&::-webkit-slider-thumb]:rounded-none
                  [&::-webkit-slider-thumb]:hover:bg-[#ff8833]
                  [&::-webkit-slider-thumb]:active:scale-95
                  [&::-webkit-slider-thumb]:transition-colors
                  [&::-webkit-slider-thumb]:ease-[cubic-bezier(0.16,1,0.3,1)]"
                title="output gain (double-click to reset)"
              />
            </div>


            <div className="flex gap-1 h-32 relative flex-1 justify-center items-end bg-black/30 p-1 border border-[#e5e5e5]/10 rounded-none">

              <div className="relative h-full w-2.5 bg-black/40 rounded-none border border-[#e5e5e5]/10 overflow-hidden">

                <div ref={outRmsLRef} className="absolute bottom-0 left-0 right-0 w-full overflow-hidden" style={{ height: "0%" }}>
                  <div
                    className="absolute bottom-0 left-0 right-0 w-full opacity-40 bg-[#00ff66]"
                    style={{
                      height: "128px",
                    }}
                  />
                </div>

                <div ref={outPeakLRef} className="absolute bottom-0 left-[25%] right-[25%] w-[50%] overflow-hidden" style={{ height: "0%" }}>
                  <div
                    className="absolute bottom-0 left-0 right-0 w-full bg-[#00ff66]"
                    style={{
                      height: "128px",
                    }}
                  />
                </div>

                <div
                  ref={outPeakHoldLRef}
                  className="absolute left-0 right-0 h-[2px] bg-white pointer-events-none z-10"
                  style={{ bottom: "0%" }}
                />
              </div>


              <div className="relative h-full w-2.5 bg-black/40 rounded-none border border-[#e5e5e5]/10 overflow-hidden">

                <div ref={outRmsRRef} className="absolute bottom-0 left-0 right-0 w-full overflow-hidden" style={{ height: "0%" }}>
                  <div
                    className="absolute bottom-0 left-0 right-0 w-full opacity-40 bg-[#00ff66]"
                    style={{
                      height: "128px",
                    }}
                  />
                </div>

                <div ref={outPeakRRef} className="absolute bottom-0 left-[25%] right-[25%] w-[50%] overflow-hidden" style={{ height: "0%" }}>
                  <div
                    className="absolute bottom-0 left-0 right-0 w-full bg-[#00ff66]"
                    style={{
                      height: "128px",
                    }}
                  />
                </div>

                <div
                  ref={outPeakHoldRRef}
                  className="absolute left-0 right-0 h-[2px] bg-white pointer-events-none z-10"
                  style={{ bottom: "0%" }}
                />
              </div>
            </div>


            <div className="relative w-6 h-32 text-[8px] font-mono text-[#b2b2b2]/60 select-none tracking-[0.08em] lowercase">
              <span className="absolute right-0 -translate-y-1/2" style={{ bottom: "100%" }}>+12</span>
              <span className="absolute right-0 -translate-y-1/2" style={{ bottom: "83.3%" }}>0</span>
              <span className="absolute right-0 -translate-y-1/2" style={{ bottom: "66.7%" }}>-12</span>
              <span className="absolute right-0 -translate-y-1/2" style={{ bottom: "50.0%" }}>-24</span>
              <span className="absolute right-0 -translate-y-1/2" style={{ bottom: "27.8%" }}>-40</span>
              <span className="absolute right-0 -translate-y-1/2 text-[#b2b2b2]/30" style={{ bottom: "0%" }}>-60</span>
            </div>
          </div>

          <div
            onClick={() => onGainChange("output", 0)}
            onKeyDown={(e) => {
              if (e.key === "Enter" || e.key === " ") {
                e.preventDefault();
                onGainChange("output", 0);
              }
            }}
            tabIndex={0}
            className="text-[10px] font-mono font-semibold text-[#b2b2b2] hover:text-[#f5f5f5] cursor-pointer transition-colors duration-150 ease-[cubic-bezier(0.16,1,0.3,1)] select-none tracking-[0.08em] lowercase focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
            title="double-click fader or click here to reset to unity"
          >
            {formatDb(outputGain)}
          </div>
        </div>
      </div>
    </div>
  );
}
