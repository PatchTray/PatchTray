using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.Linq;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Threading;
using System.Windows.Input;
using System.Windows.Threading;
using Microsoft.Win32;
using WixToolset.Mba.Core;

namespace PatchTrayInstaller.ViewModels
{
    /// <summary>
    /// Coarse-grained installer state machine. The UI binds visibility and
    /// button availability to this single property.
    /// </summary>
    public enum InstallerState
    {
        /// <summary>
        /// Detection in flight. Distinct from <see cref="Idle"/> so the
        /// footer offers no action before the engine knows what it is
        /// looking at.
        /// </summary>
        Detecting,

        /// <summary>Detection finished; waiting for the user to confirm.</summary>
        Idle,

        /// <summary>Plan + apply in progress.</summary>
        Installing,

        /// <summary>Apply completed successfully.</summary>
        Done,

        /// <summary>The user cancelled; the engine rolled back.</summary>
        Cancelled,

        /// <summary>Apply failed; user may retry or exit.</summary>
        Error,
    }

    /// <summary>
    /// View-model for the single-screen PatchTray installer UI. Wires Burn
    /// engine events to observable properties and exposes the primary action
    /// plus Cancel / Retry / Finish commands.
    ///
    /// Also drives non-interactive runs (<c>/quiet</c>, <c>/passive</c>), in
    /// which case no dispatcher is attached and callbacks execute inline on
    /// the engine thread.
    /// </summary>
    public sealed class InstallerViewModel : INotifyPropertyChanged
    {
        // Standard installer exit codes. Anything scripting the bootstrapper
        // (CI, enterprise deployment, the updater) keys off these.
        private const int ExitSuccess = 0;
        private const int ExitUserCancelled = 1602;   // ERROR_INSTALL_USEREXIT
        private const int ExitFailure = 1603;         // ERROR_INSTALL_FAILURE
        private const int ExitRebootRequired = 3010;  // ERROR_SUCCESS_REBOOT_REQUIRED

        /// <summary>HRESULT_FROM_WIN32(ERROR_INSTALL_USEREXIT).</summary>
        private const int HResultUserCancelled = unchecked((int)0x80070642);

        /// <summary>
        /// How long to wait for PatchTray to exit after being asked to quit.
        /// Deterministic teardown stops the event pump, stops the audio
        /// engine, and destroys the JUCE graph on the main thread.
        /// </summary>
        private const int QuitTimeout = 20_000;

        private const string AppExecutableName = "patchtray.exe";
        private const string UninstallRegistryPath = @"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";

        /// <summary>
        /// Maps Burn package ids (declared in bundle.wxs) to user-facing
        /// names. Burn derives an id from the file name when none is given,
        /// which would otherwise leak strings like
        /// "PatchTray_0.4.2_x64_en-US" into the status line.
        /// </summary>
        private static readonly Dictionary<string, string> PackageDisplayNames = new()
        {
            ["PatchTrayMsi"] = "PatchTray",
        };

        private readonly CustomBA _ba;
        private readonly IEngine _engine;

        /// <summary>The action Burn was invoked with, not an assumed install.</summary>
        private readonly LaunchAction _requestedAction;

        /// <summary>
        /// The action that will actually be planned. Starts as
        /// <see cref="_requestedAction"/> and is replaced when the user picks
        /// repair or uninstall from the maintenance screen.
        /// </summary>
        private LaunchAction _action;

        private readonly Display _display;

        /// <summary>
        /// True when tauri-plugin-updater launched this bundle. The BA keeps
        /// this decision because the updater markers are consumed before the
        /// MSI package runs, and the BA is the process that must relaunch the
        /// app in the signed-in user's context after a successful apply.
        /// </summary>
        private readonly bool _isUpdaterLaunch;

        /// <summary>Signalled on every terminal outcome, for headless runs.</summary>
        private readonly ManualResetEventSlim _completed = new(false);

        /// <summary>Null until a window exists; null forever when headless.</summary>
        private Dispatcher? _dispatcher;

        /// <summary>Owner window for the UAC prompt; Zero lets the OS choose.</summary>
        private IntPtr _parentWindow = IntPtr.Zero;

        /// <summary>
        /// Read from engine callbacks on the engine thread, so it must not be
        /// marshalled or cached.
        /// </summary>
        private volatile bool _cancelRequested;

        /// <summary>
        /// Set after a successful interactive install so the checked-by-
        /// default launch behavior occurs when the user chooses Finish.
        /// </summary>
        private bool _launchOnFinish;

        /// <summary>
        /// True when detection found this exact bundle already registered.
        /// Set on the engine thread during DetectBegin, read once detection
        /// has completed.
        /// </summary>
        private bool _bundleInstalled;

        private InstallerState _state = InstallerState.Detecting;
        private int _progressPercentage;
        private string _statusText = "Preparing…";
        private string _errorMessage = string.Empty;
        private string _version = string.Empty;

        public InstallerViewModel(CustomBA ba, IBootstrapperCommand command)
        {
            _ba = ba;
            _engine = ba.Engine;

            // Burn passes Uninstall when launched from Add/Remove Programs,
            // and Modify/Repair from the maintenance entry point. Treating
            // every invocation as an install would reinstall on uninstall.
            _requestedAction = command.Action == LaunchAction.Unknown
                ? LaunchAction.Install
                : command.Action;
            _action = _requestedAction;

            // An update launched by tauri-plugin-updater must never sit there
            // waiting for a click. Clients built before installerArgs was
            // configured pass no /quiet, so Burn would otherwise choose Full
            // display and show an interactive installer mid-auto-update.
            // Downgrade to Passive; never upgrade an already-silent run.
            _isUpdaterLaunch = IsUpdaterLaunch(command);
            _display = command.Display == Display.Full && _isUpdaterLaunch
                ? Display.Passive
                : command.Display;

            // Display from the splash screen, if Burn supplied one.
            _parentWindow = command.SplashScreen;

            // Display version from the bundle, if available.
            try
            {
                Version = _engine.GetVariableVersion("WixBundleVersion");
            }
            catch
            {
                Version = string.Empty;
            }

            // --- Engine event wiring ---
            _ba.DetectBegin += OnDetectBegin;
            _ba.DetectComplete += OnDetectComplete;
            _ba.PlanComplete += OnPlanComplete;
            _ba.ApplyBegin += OnApplyBegin;
            _ba.ExecutePackageBegin += OnExecutePackageBegin;
            _ba.ExecuteProgress += OnExecuteProgress;
            _ba.Progress += OnProgress;
            _ba.Error += OnError;
            _ba.ExecuteFilesInUse += OnExecuteFilesInUse;
            _ba.ApplyComplete += OnApplyComplete;

            // --- Commands ---
            PrimaryCommand = new RelayCommand(ExecutePrimary, () => State == InstallerState.Idle);
            RepairCommand = new RelayCommand(() => ExecuteMaintenance(LaunchAction.Repair), () => State == InstallerState.Idle);
            UninstallCommand = new RelayCommand(() => ExecuteMaintenance(LaunchAction.Uninstall), () => State == InstallerState.Idle);
            CancelCommand = new RelayCommand(ExecuteCancel, () => State == InstallerState.Idle || State == InstallerState.Installing);
            RetryCommand = new RelayCommand(ExecuteRetry, () => State == InstallerState.Error);
            FinishCommand = new RelayCommand(ExecuteFinish, () => State != InstallerState.Installing);

            StatusText = $"Preparing to {VerbLower}…";
        }

        /// <summary>
        /// Raised when the window should close. Terminal states raise this
        /// automatically unless the user is expected to dismiss the result.
        /// </summary>
        public event EventHandler? CloseRequested;

        /// <summary>
        /// Process exit code. Written on the engine thread before completion
        /// is signalled; read after the dispatcher loop ends.
        /// </summary>
        public int ExitCode { get; private set; } = ExitSuccess;

        /// <summary>
        /// True only for a full interactive run. Passive shows progress but
        /// offers no controls; None/Embedded show nothing at all.
        /// </summary>
        public bool IsInteractive => _display == Display.Full;

        /// <summary>
        /// The display mode actually in force, after downgrading an
        /// updater-initiated run. <see cref="CustomBA"/> uses this to decide
        /// whether to create a window.
        /// </summary>
        public Display EffectiveDisplay => _display;

        /// <summary>
        /// Called once the window has a handle, so engine callbacks can be
        /// marshalled and the UAC prompt can be parented correctly.
        /// </summary>
        public void AttachWindow(Dispatcher dispatcher, IntPtr handle)
        {
            _dispatcher = dispatcher;
            if (handle != IntPtr.Zero)
            {
                _parentWindow = handle;
            }
        }

        /// <summary>Blocks a headless run until a terminal state is reached.</summary>
        public void WaitForCompletion() => _completed.Wait();

        /// <summary>
        /// True when this run was started by tauri-plugin-updater rather than
        /// by a person.
        ///
        /// The plugin classifies any .exe payload as NSIS and always appends
        /// <c>/UPDATE</c> and <c>/ARGS</c> — <c>clear_installer_args()</c>
        /// cannot remove them. Burn consumes <c>/UPDATE</c> itself, so
        /// <c>/ARGS</c> is the token that survives into the pass-through
        /// command line; both are matched in case that changes.
        /// </summary>
        private static bool IsUpdaterLaunch(IBootstrapperCommand command)
        {
            var commandLine = command.CommandLine;
            if (string.IsNullOrWhiteSpace(commandLine))
            {
                return false;
            }

            return commandLine
                .Split(new[] { ' ', '\t' }, StringSplitOptions.RemoveEmptyEntries)
                .Any(token => token.Equals("/ARGS", StringComparison.OrdinalIgnoreCase)
                           || token.Equals("-ARGS", StringComparison.OrdinalIgnoreCase)
                           || token.Equals("/UPDATE", StringComparison.OrdinalIgnoreCase)
                           || token.Equals("-UPDATE", StringComparison.OrdinalIgnoreCase));
        }

        // --- Action vocabulary ---

        /// <summary>"Install" / "Uninstall" / "Repair" / "Modify".</summary>
        public string Verb => _action switch
        {
            LaunchAction.Uninstall or LaunchAction.UnsafeUninstall => "Uninstall",
            LaunchAction.Repair => "Repair",
            LaunchAction.Modify => "Modify",
            _ => "Install",
        };

        private string VerbLower => Verb.ToLowerInvariant();

        /// <summary>"Installing" / "Uninstalling" / "Repairing" / "Modifying".</summary>
        private string VerbProgressive => _action switch
        {
            LaunchAction.Uninstall or LaunchAction.UnsafeUninstall => "Uninstalling",
            LaunchAction.Repair => "Repairing",
            LaunchAction.Modify => "Modifying",
            _ => "Installing",
        };

        /// <summary>Footer primary button label, e.g. "[ uninstall ]".</summary>
        public string PrimaryActionLabel => $"[ {VerbLower} ]";

        /// <summary>
        /// True when the bundle is already installed and the user launched the
        /// bootstrapper directly or chose Modify in Windows Settings. A direct
        /// launch is reported as Install and the Settings entry as Modify; in
        /// both cases the useful destination is the repair/uninstall chooser.
        ///
        /// Not true for the ARP entry points, which pass an explicit action, or
        /// for a newer bundle over an older one: that registers separately and
        /// is detected as a related bundle, so it correctly reads as an install.
        /// </summary>
        public bool ShowMaintenanceActions =>
            State == InstallerState.Idle
            && _bundleInstalled
            && (_requestedAction is LaunchAction.Install or LaunchAction.Modify);

        /// <summary>The ordinary single-action footer, i.e. not maintenance.</summary>
        public bool ShowPrimaryAction =>
            State == InstallerState.Idle && !ShowMaintenanceActions;

        // --- Observable properties ---

        public InstallerState State
        {
            get => _state;
            private set
            {
                if (_state == value) return;
                _state = value;
                OnPropertyChanged();

                // Footer visibility is a function of state as well as of what
                // detection found, so both derived flags must be republished.
                OnPropertyChanged(nameof(ShowMaintenanceActions));
                OnPropertyChanged(nameof(ShowPrimaryAction));

                // UI-thread affine, and pointless with no bound commands.
                // Calling it headless would spin up a dispatcher on the
                // engine thread that never pumps.
                if (_dispatcher is not null)
                {
                    CommandManager.InvalidateRequerySuggested();
                }
            }
        }

        /// <summary>Overall progress 0–100.</summary>
        public int ProgressPercentage
        {
            get => _progressPercentage;
            private set
            {
                if (_progressPercentage == value) return;
                _progressPercentage = value;
                OnPropertyChanged();
            }
        }

        public string StatusText
        {
            get => _statusText;
            private set
            {
                if (_statusText == value) return;
                _statusText = value;
                OnPropertyChanged();
            }
        }

        public string ErrorMessage
        {
            get => _errorMessage;
            private set
            {
                if (_errorMessage == value) return;
                _errorMessage = value;
                OnPropertyChanged();
            }
        }

        /// <summary>Bundle version shown in the header.</summary>
        public string Version
        {
            get => _version;
            private set
            {
                if (_version == value) return;
                _version = value;
                OnPropertyChanged();
            }
        }

        // --- Commands ---

        public ICommand PrimaryCommand { get; }
        public ICommand RepairCommand { get; }
        public ICommand UninstallCommand { get; }
        public ICommand CancelCommand { get; }
        public ICommand RetryCommand { get; }
        public ICommand FinishCommand { get; }

        // --- Engine event handlers ---
        //
        // These arrive on a Burn engine thread. Anything that mutates bound
        // state goes through OnUi(); anything that must be visible to the
        // engine before the handler returns (e.Cancel, e.Result) is set
        // synchronously and must never be marshalled.

        /// <summary>
        /// A Full registration type means this bundle is already recorded in
        /// Add/Remove Programs. InProgress means a previous run died partway
        /// through, which is a resume rather than a maintenance situation.
        /// </summary>
        private void OnDetectBegin(object? sender, DetectBeginEventArgs e)
        {
            _bundleInstalled = e.RegistrationType == RegistrationType.Full;
        }

        private void OnDetectComplete(object? sender, DetectCompleteEventArgs e)
        {
            if (e.Status < 0)
            {
                Fail($"Detection failed (0x{e.Status:X8}).");
                return;
            }

            // A full interactive run waits for explicit consent. Passive and
            // silent runs proceed on their own.
            if (IsInteractive)
            {
                OnUi(() =>
                {
                    State = InstallerState.Idle;
                    StatusText = ShowMaintenanceActions
                        ? "PatchTray is already installed"
                        : $"Ready to {VerbLower}";
                });
                return;
            }

            Guarded(() => _engine.Plan(_action), "Planning");
        }

        private void OnPlanComplete(object? sender, PlanCompleteEventArgs e)
        {
            if (e.Status < 0)
            {
                Fail($"Planning failed (0x{e.Status:X8}).");
                return;
            }

            OnUi(() =>
            {
                State = InstallerState.Installing;
                StatusText = $"{VerbProgressive}…";
            });

            // Ask a running PatchTray to exit before its files are touched.
            CloseRunningApp();

            // Called on the engine thread deliberately, not marshalled.
            Guarded(() => _engine.Apply(ParentWindowOrDesktop()), "Apply");
        }

        /// <summary>
        /// Asks any running PatchTray to shut down gracefully by launching its
        /// own executable with <c>--quit</c>; the app's single-instance plugin
        /// forwards that to the live instance, which tears the audio engine
        /// down and exits.
        ///
        /// Restart Manager cannot do this: tao does not handle
        /// WM_QUERYENDSESSION, and its WM_ENDSESSION path assumes the OS will
        /// terminate the process, which does not happen for an RM-initiated
        /// close. Verified by observation — RM asks and PatchTray ignores it.
        ///
        /// Never kills anything. If the app does not exit, the files-in-use
        /// path reports it and the user closes it by hand.
        /// </summary>
        private void CloseRunningApp()
        {
            Process[] running;
            try
            {
                running = Process.GetProcessesByName("patchtray");
            }
            catch
            {
                return;
            }

            if (running.Length == 0)
            {
                return;
            }

            OnUi(() => StatusText = "Closing PatchTray…");
            _engine.Log(LogLevel.Standard, $"Asking {running.Length} PatchTray process(es) to quit.");

            foreach (var process in running)
            {
                try
                {
                    // Take the image path from the process itself rather than
                    // guessing an install location.
                    var imagePath = process.MainModule?.FileName;
                    if (string.IsNullOrEmpty(imagePath))
                    {
                        continue;
                    }

                    Process.Start(new ProcessStartInfo(imagePath, "--quit") { UseShellExecute = false });
                }
                catch (Exception ex)
                {
                    _engine.Log(LogLevel.Error, $"Could not signal PatchTray to quit: {ex.Message}");
                }
            }

            foreach (var process in running)
            {
                try
                {
                    // Engine teardown destroys the JUCE graph on the main
                    // thread, so allow real time for it.
                    if (!process.WaitForExit(QuitTimeout))
                    {
                        _engine.Log(LogLevel.Error,
                            $"PatchTray (pid {process.Id}) did not exit within {QuitTimeout / 1000}s.");
                    }
                }
                catch
                {
                    // Already gone, or not ours to wait on.
                }
                finally
                {
                    process.Dispose();
                }
            }
        }

        /// <summary>
        /// Burn rejects a NULL hwndParent with E_INVALIDARG — it is not a
        /// "let the OS choose" sentinel. Headless runs have no window, so
        /// fall back to the desktop.
        /// </summary>
        private IntPtr ParentWindowOrDesktop()
            => _parentWindow != IntPtr.Zero ? _parentWindow : GetDesktopWindow();

        [DllImport("user32.dll")]
        private static extern IntPtr GetDesktopWindow();

        /// <summary>
        /// Runs an engine call, converting any exception into a terminal
        /// failure. Without this an exception escaping a callback leaves the
        /// engine with no further events to raise, and a headless run blocks
        /// on <see cref="WaitForCompletion"/> forever.
        /// </summary>
        private void Guarded(Action engineCall, string stage)
        {
            try
            {
                engineCall();
            }
            catch (Exception ex)
            {
                Fail($"{stage} failed: {ex.Message}");
            }
        }

        private void OnApplyBegin(object? sender, ApplyBeginEventArgs e)
        {
            if (_cancelRequested)
            {
                e.Cancel = true;
            }
        }

        private void OnExecutePackageBegin(object? sender, ExecutePackageBeginEventArgs e)
        {
            if (_cancelRequested)
            {
                e.Cancel = true;
                return;
            }

            // Never surface a raw Burn package id; fall back to generic copy
            // for any package that has no display name mapped.
            var text = PackageDisplayNames.TryGetValue(e.PackageId ?? string.Empty, out var name)
                ? $"{VerbProgressive} {name}…"
                : $"{VerbProgressive}…";

            OnUi(() => StatusText = text);
        }

        private void OnExecuteProgress(object? sender, ExecuteProgressEventArgs e)
        {
            if (_cancelRequested)
            {
                e.Cancel = true;
                return;
            }

            var percentage = e.OverallPercentage;
            OnUi(() => ProgressPercentage = percentage);
        }

        private void OnProgress(object? sender, ProgressEventArgs e)
        {
            if (_cancelRequested)
            {
                e.Cancel = true;
            }
        }

        private void OnError(object? sender, ErrorEventArgs e)
        {
            // Without a handler the engine gets no result for the error and
            // apply can stall. Abort so the engine rolls back and reports the
            // failure through ApplyComplete, which drives the error UI.
            e.Result = _cancelRequested ? Result.Cancel : Result.Abort;

            var message = string.IsNullOrWhiteSpace(e.ErrorMessage)
                ? $"{e.ErrorType} error {e.ErrorCode}."
                : e.ErrorMessage.Trim();

            OnUi(() => ErrorMessage = message);
        }

        private void OnExecuteFilesInUse(object? sender, ExecuteFilesInUseEventArgs e)
        {
            // Reaching here means the --quit handshake in CloseRunningApp did
            // not free the files. Restart Manager is deliberately NOT asked:
            // it was tried and observed to do nothing, because PatchTray never
            // acts on the session-end messages RM sends. Authorising it would
            // only stall and then fail anyway.
            //
            // Abort so the engine rolls back, and tell the user exactly what to
            // do — [ retry ] re-runs detect → plan → apply, including another
            // quit attempt.
            e.Result = Result.Abort;

            var files = e.Files?.Where(f => !string.IsNullOrWhiteSpace(f)).ToArray() ?? Array.Empty<string>();
            var detail = files.Length > 0
                ? " Still in use: " + string.Join(", ", files.Take(3))
                : string.Empty;

            OnUi(() => ErrorMessage =
                "PatchTray could not be closed automatically. Quit it from the system tray, " +
                $"then choose retry.{detail}");
        }

        private void OnApplyComplete(object? sender, ApplyCompleteEventArgs e)
        {
            var cancelled = _cancelRequested || e.Status == HResultUserCancelled;

            if (cancelled)
            {
                ExitCode = ExitUserCancelled;
                OnUi(() =>
                {
                    State = InstallerState.Cancelled;
                    ProgressPercentage = 0;
                    StatusText = $"{Verb} cancelled";
                });
            }
            else if (e.Status >= 0)
            {
                ExitCode = e.Restart == ApplyRestart.RestartRequired
                    ? ExitRebootRequired
                    : ExitSuccess;

                // Publish this before the Done state enables [ finish ].
                _launchOnFinish = ShouldLaunchOnFinish();

                OnUi(() =>
                {
                    State = InstallerState.Done;
                    ProgressPercentage = 100;
                    StatusText = _action switch
                    {
                        LaunchAction.Uninstall or LaunchAction.UnsafeUninstall => "Uninstall complete",
                        LaunchAction.Repair => "Repair complete",
                        LaunchAction.Modify => "Update complete",
                        _ => "Installation complete",
                    };
                });

                if (ShouldLaunchAfterApply())
                {
                    TryLaunchInstalledApp();
                }
            }
            else
            {
                ExitCode = ExitFailure;
                OnUi(() =>
                {
                    State = InstallerState.Error;
                    StatusText = $"{Verb} failed";
                    if (string.IsNullOrEmpty(ErrorMessage))
                    {
                        ErrorMessage = $"{Verb} failed (0x{e.Status:X8}).";
                    }
                });
            }

            Complete();
        }

        // --- Command implementations ---

        private void ExecutePrimary()
        {
            OnUi(() =>
            {
                State = InstallerState.Installing;
                StatusText = $"{VerbProgressive}…";
            });

            Guarded(() => _engine.Plan(_action), "Planning");
        }

        /// <summary>
        /// Repair or uninstall chosen from the maintenance screen. The action
        /// replaces the one Burn was launched with, so every subsequent status
        /// line, error message and completion string reads correctly.
        /// </summary>
        private void ExecuteMaintenance(LaunchAction action)
        {
            _action = action;
            OnPropertyChanged(nameof(Verb));
            OnPropertyChanged(nameof(PrimaryActionLabel));

            ExecutePrimary();
        }

        private void ExecuteCancel()
        {
            if (State == InstallerState.Installing)
            {
                // Burn cancels by observing a cancellation request from a
                // progress callback and rolling back. Calling Quit here would
                // abandon the apply mid-flight with no rollback.
                _cancelRequested = true;
                StatusText = "Cancelling…";
                return;
            }

            _cancelRequested = true;
            ExitCode = ExitUserCancelled;
            State = InstallerState.Cancelled;
            Complete();
            CloseRequested?.Invoke(this, EventArgs.Empty);
        }

        private void ExecuteRetry()
        {
            _cancelRequested = false;
            _launchOnFinish = false;
            _completed.Reset();
            ExitCode = ExitSuccess;

            State = InstallerState.Detecting;
            ErrorMessage = string.Empty;
            ProgressPercentage = 0;
            StatusText = "Retrying…";

            _engine.Detect();
        }

        private void ExecuteFinish()
        {
            if (_launchOnFinish)
            {
                _launchOnFinish = false;
                TryLaunchInstalledApp();
            }

            CloseRequested?.Invoke(this, EventArgs.Empty);
        }

        // --- Helpers ---

        /// <summary>
        /// Updater launches plan an install. Explicit update actions are
        /// included for completeness, while layout/cache/uninstall actions
        /// must never start the installed app.
        /// </summary>
        private bool ShouldLaunchAfterApply()
            => _isUpdaterLaunch
            && _action is LaunchAction.Install
                or LaunchAction.UpdateReplace
                or LaunchAction.UpdateReplaceEmbedded;

        /// <summary>
        /// A person completing a normal install expects the application to
        /// open when they choose Finish. Silent enterprise installs, repairs,
        /// and uninstalls must not start an interactive process.
        /// </summary>
        private bool ShouldLaunchOnFinish()
            => IsInteractive
            && !_isUpdaterLaunch
            && _action is LaunchAction.Install
                or LaunchAction.UpdateReplace
                or LaunchAction.UpdateReplaceEmbedded;

        /// <summary>
        /// Starts PatchTray from the unelevated BA after Burn's elevated child
        /// has finished the package transaction. Launch failure does not turn
        /// a successful installation into a failed one, but it is recorded in
        /// the bundle log for diagnosis.
        /// </summary>
        private void TryLaunchInstalledApp()
        {
            try
            {
                var imagePath = FindInstalledAppPath();
                if (imagePath is null)
                {
                    _engine.Log(LogLevel.Error,
                        "Installation succeeded, but the installed PatchTray executable could not be found.");
                    return;
                }

                using var process = Process.Start(new ProcessStartInfo
                {
                    FileName = imagePath,
                    WorkingDirectory = System.IO.Path.GetDirectoryName(imagePath) ?? string.Empty,
                    UseShellExecute = true,
                });

                if (process is null)
                {
                    _engine.Log(LogLevel.Error,
                        $"Installation succeeded, but Windows did not start '{imagePath}'.");
                    return;
                }

                _engine.Log(LogLevel.Standard,
                    $"Launched PatchTray from '{imagePath}' (pid {process.Id}).");
            }
            catch (Exception ex)
            {
                _engine.Log(LogLevel.Error,
                    $"Installation succeeded, but PatchTray could not be launched: {ex.Message}");
            }
        }

        /// <summary>
        /// Finds the MSI's registered install location. The hidden MSI ARP
        /// entry is machine-owned even though Burn hides it from Settings,
        /// which avoids trusting a user-writable path when the bundle happens
        /// to have been started elevated.
        /// </summary>
        private string? FindInstalledAppPath()
        {
            string? fallback = null;

            foreach (var view in new[] { RegistryView.Registry64, RegistryView.Registry32 })
            {
                using var machine = RegistryKey.OpenBaseKey(RegistryHive.LocalMachine, view);
                using var uninstall = machine.OpenSubKey(UninstallRegistryPath);
                if (uninstall is null)
                {
                    continue;
                }

                foreach (var subkeyName in uninstall.GetSubKeyNames())
                {
                    using var product = uninstall.OpenSubKey(subkeyName);
                    if (product is null
                        || !string.Equals(product.GetValue("DisplayName") as string,
                            "PatchTray", StringComparison.OrdinalIgnoreCase)
                        || !Equals(product.GetValue("WindowsInstaller"), 1))
                    {
                        continue;
                    }

                    var installLocation = product.GetValue("InstallLocation") as string;
                    if (string.IsNullOrWhiteSpace(installLocation))
                    {
                        continue;
                    }

                    var candidate = System.IO.Path.Combine(installLocation, AppExecutableName);
                    if (!System.IO.File.Exists(candidate))
                    {
                        continue;
                    }

                    fallback ??= candidate;

                    var installedVersion = product.GetValue("DisplayVersion") as string;
                    if (!string.IsNullOrWhiteSpace(Version)
                        && string.Equals(installedVersion, Version, StringComparison.OrdinalIgnoreCase))
                    {
                        return candidate;
                    }
                }
            }

            if (fallback is not null)
            {
                return fallback;
            }

            // Defensive fallbacks for a damaged/missing ARP entry. These are
            // the fixed default roots used by current and legacy installers.
            foreach (var root in new[]
            {
                Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),
                Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            })
            {
                var candidate = System.IO.Path.Combine(root, "PatchTray", AppExecutableName);
                if (System.IO.File.Exists(candidate))
                {
                    return candidate;
                }
            }

            return null;
        }

        /// <summary>
        /// Terminal failure outside of apply (detect or plan). Records the
        /// exit code and releases any headless waiter.
        /// </summary>
        private void Fail(string message)
        {
            ExitCode = ExitFailure;
            OnUi(() =>
            {
                State = InstallerState.Error;
                ErrorMessage = message;
                StatusText = $"{Verb} failed";
            });
            Complete();
        }

        /// <summary>
        /// Releases a headless waiter, and closes the window for runs the
        /// user is not expected to dismiss (passive).
        /// </summary>
        private void Complete()
        {
            _completed.Set();

            if (!IsInteractive)
            {
                CloseRequested?.Invoke(this, EventArgs.Empty);
            }
        }

        /// <summary>
        /// Runs an action on the UI thread. Executes inline when headless
        /// (no dispatcher) or when already on the right thread.
        /// </summary>
        private void OnUi(Action action)
        {
            var dispatcher = _dispatcher;
            if (dispatcher is null || dispatcher.CheckAccess())
            {
                action();
                return;
            }

            dispatcher.Invoke(action);
        }

        // --- INotifyPropertyChanged ---

        public event PropertyChangedEventHandler? PropertyChanged;

        private void OnPropertyChanged([CallerMemberName] string? propertyName = null)
        {
            PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(propertyName));
        }
    }

    /// <summary>
    /// Minimal ICommand implementation with CanExecute requery support.
    /// </summary>
    public sealed class RelayCommand : ICommand
    {
        private readonly Action _execute;
        private readonly Func<bool> _canExecute;

        public RelayCommand(Action execute, Func<bool>? canExecute = null)
        {
            _execute = execute;
            _canExecute = canExecute ?? (() => true);
        }

        public bool CanExecute(object? parameter) => _canExecute();
        public void Execute(object? parameter) => _execute();

        public event EventHandler? CanExecuteChanged
        {
            add => CommandManager.RequerySuggested += value;
            remove => CommandManager.RequerySuggested -= value;
        }
    }
}
