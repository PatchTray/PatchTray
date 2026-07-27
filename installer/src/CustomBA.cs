using System;
using System.Threading;
using System.Windows;
using System.Windows.Interop;
using PatchTrayInstaller.ViewModels;
using WixToolset.Mba.Core;

namespace PatchTrayInstaller
{
    /// <summary>
    /// Factory that creates the PatchTray managed bootstrapper application.
    /// Required by the WiX Burn host to instantiate the BA.
    /// </summary>
    public class CustomBAFactory : BaseBootstrapperApplicationFactory
    {
        protected override IBootstrapperApplication Create(
            IEngine engine,
            IBootstrapperCommand command)
        {
            return new CustomBA(engine, command);
        }
    }

    /// <summary>
    /// PatchTray managed bootstrapper application entry point.
    /// </summary>
    public class CustomBA : BootstrapperApplication
    {
        private readonly IBootstrapperCommand _command;

        /// <summary>
        /// Called by <see cref="CustomBAFactory.Create"/>. The engine is
        /// passed to the base class which stores it in the protected
        /// <c>engine</c> field.
        /// </summary>
        public CustomBA(IEngine engine, IBootstrapperCommand command)
            : base(engine)
        {
            _command = command;
        }

        /// <summary>
        /// Burn entry point. Runs with a window for Full and Passive display,
        /// and headlessly for None and Embedded (i.e. <c>/quiet</c>), then
        /// quits the engine with the real outcome of the run.
        /// </summary>
        protected override void Run()
        {
            int exitCode;

            try
            {
                this.Engine.Log(LogLevel.Standard,
                    $"PatchTray BA starting: action={_command.Action}, display={_command.Display}, " +
                    $"apartment={Thread.CurrentThread.GetApartmentState()}, " +
                    $"passthrough='{_command.CommandLine}'");

                // The view-model owns the effective display: it downgrades an
                // updater-initiated Full run to Passive.
                var viewModel = new InstallerViewModel(this, _command);

                exitCode = viewModel.EffectiveDisplay == Display.Full
                        || viewModel.EffectiveDisplay == Display.Passive
                    ? RunWithWindow(viewModel)
                    : RunHeadless(viewModel);
            }
            catch (Exception ex)
            {
                // Without this the exception escapes into the native host and
                // the run stalls with nothing written to the Burn log.
                this.Engine.Log(LogLevel.Error, $"PatchTray BA failed: {ex}");
                exitCode = 1603;
            }

            this.Engine.Log(LogLevel.Standard, $"PatchTray BA exiting with {exitCode}.");
            this.Engine.Quit(exitCode);
        }

        /// <summary>
        /// Full and Passive display. Engine callbacks arrive on an engine
        /// thread and are marshalled onto this dispatcher by the view-model.
        /// </summary>
        private int RunWithWindow(InstallerViewModel viewModel)
        {
            var app = new Application();
            AppResources.MergeInto(app);

            var window = new MainWindow(viewModel);

            // Hand the view-model the dispatcher and the window handle. The
            // handle only exists once the HWND is created, and parents the
            // UAC prompt to the installer rather than to the desktop.
            window.SourceInitialized += (_, _) =>
                viewModel.AttachWindow(window.Dispatcher, new WindowInteropHelper(window).Handle);

            // Start detection only once the dispatcher is pumping, so a
            // callback marshalled onto it cannot block before the loop runs.
            // Loaded is not guaranteed to fire only once, and detecting twice
            // would restart the state machine mid-run.
            var detectStarted = false;
            window.Loaded += (_, _) =>
            {
                if (detectStarted) return;
                detectStarted = true;
                this.Engine.Detect();
            };

            viewModel.CloseRequested += (_, _) => window.Dispatcher.Invoke(window.Close);

            app.Run(window);

            return viewModel.ExitCode;
        }

        /// <summary>
        /// None and Embedded display. No WPF application is created at all;
        /// the view-model runs its state machine inline on the engine thread
        /// and this call blocks until a terminal state is reached.
        /// </summary>
        private int RunHeadless(InstallerViewModel viewModel)
        {
            this.Engine.Detect();
            viewModel.WaitForCompletion();

            return viewModel.ExitCode;
        }

        /// <summary>
        /// Exposes the protected engine field to the view-model.
        /// </summary>
        internal IEngine Engine => this.engine;
    }
}
