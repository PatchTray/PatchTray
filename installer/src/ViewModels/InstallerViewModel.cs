using System;
using System.ComponentModel;
using System.Runtime.CompilerServices;
using System.Windows.Input;
using WixToolset.Mba.Core;

namespace PatchTrayInstaller.ViewModels
{
    /// <summary>
    /// Coarse-grained installer state machine. The UI binds visibility and
    /// button availability to this single property.
    /// </summary>
    public enum InstallerState
    {
        /// <summary>Detecting / waiting for user action.</summary>
        Idle,

        /// <summary>Plan + apply in progress.</summary>
        Installing,

        /// <summary>Apply completed successfully.</summary>
        Done,

        /// <summary>Apply failed; user may retry or exit.</summary>
        Error,
    }

    /// <summary>
    /// View-model for the single-screen PatchTray installer UI. Wires Burn
    /// engine events to observable properties and exposes Install / Cancel /
    /// Retry / Finish commands.
    /// </summary>
    public sealed class InstallerViewModel : INotifyPropertyChanged
    {
        private readonly CustomBA _ba;
        private readonly IBootstrapperCommand _command;
        private readonly IEngine _engine;

        private InstallerState _state = InstallerState.Idle;
        private int _progressPercentage;
        private string _statusText = "Preparing…";
        private string _errorMessage = string.Empty;
        private string _version = string.Empty;

        public InstallerViewModel(CustomBA ba, IBootstrapperCommand command)
        {
            _ba = ba;
            _command = command;
            _engine = ba.Engine;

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
            _ba.DetectComplete += OnDetectComplete;
            _ba.PlanComplete += OnPlanComplete;
            _ba.ExecutePackageBegin += OnExecutePackageBegin;
            _ba.ExecuteProgress += OnExecuteProgress;
            _ba.ApplyComplete += OnApplyComplete;

            // --- Commands ---
            InstallCommand = new RelayCommand(ExecuteInstall, () => State == InstallerState.Idle);
            CancelCommand = new RelayCommand(ExecuteCancel, () => State == InstallerState.Idle || State == InstallerState.Installing);
            RetryCommand = new RelayCommand(ExecuteRetry, () => State == InstallerState.Error);
            FinishCommand = new RelayCommand(ExecuteFinish, () => State == InstallerState.Done || State == InstallerState.Error);
        }

        // --- Observable properties ---

        public InstallerState State
        {
            get => _state;
            private set
            {
                if (_state == value) return;
                _state = value;
                OnPropertyChanged();
                CommandManager.InvalidateRequerySuggested();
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

        public ICommand InstallCommand { get; }
        public ICommand CancelCommand { get; }
        public ICommand RetryCommand { get; }
        public ICommand FinishCommand { get; }

        // --- Engine event handlers ---

        private void OnDetectComplete(object? sender, DetectCompleteEventArgs e)
        {
            // Auto-plan an install if detection succeeded. The engine's
            // default action is Install when launched from the setup exe.
            StatusText = "Ready to install";
            if (e.Status >= 0)
            {
                _engine.Plan(LaunchAction.Install);
            }
            else
            {
                State = InstallerState.Error;
                ErrorMessage = $"Detection failed (status {e.Status}).";
            }
        }

        private void OnPlanComplete(object? sender, PlanCompleteEventArgs e)
        {
            if (e.Status >= 0)
            {
                State = InstallerState.Installing;
                StatusText = "Installing…";
                // Apply using the splash screen handle as the parent window
                // for UAC elevation. IntPtr.Zero lets the OS choose.
                _engine.Apply(IntPtr.Zero);
            }
            else
            {
                State = InstallerState.Error;
                ErrorMessage = $"Planning failed (status {e.Status}).";
            }
        }

        private void OnExecutePackageBegin(object? sender, ExecutePackageBeginEventArgs e)
        {
            StatusText = string.IsNullOrEmpty(e.PackageId)
                ? "Installing…"
                : $"Installing {e.PackageId}…";
        }

        private void OnExecuteProgress(object? sender, ExecuteProgressEventArgs e)
        {
            ProgressPercentage = e.OverallPercentage;
        }

        private void OnApplyComplete(object? sender, ApplyCompleteEventArgs e)
        {
            if (e.Status >= 0)
            {
                State = InstallerState.Done;
                ProgressPercentage = 100;
                StatusText = "Installation complete";
            }
            else
            {
                State = InstallerState.Error;
                ErrorMessage = $"Installation failed (status {e.Status}).";
                StatusText = "Installation failed";
            }
        }

        // --- Command implementations ---

        private void ExecuteInstall()
        {
            _engine.Plan(LaunchAction.Install);
        }

        private void ExecuteCancel()
        {
            _engine.Quit(0);
        }

        private void ExecuteRetry()
        {
            State = InstallerState.Idle;
            ErrorMessage = string.Empty;
            ProgressPercentage = 0;
            StatusText = "Retrying…";
            _engine.Detect();
        }

        private void ExecuteFinish()
        {
            _engine.Quit(0);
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