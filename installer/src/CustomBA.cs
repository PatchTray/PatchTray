using System.Windows;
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
        /// Burn entry point. Creates the WPF application, merges the
        /// installer resource dictionary (App.xaml), creates the view-model,
        /// shows the main window, runs the dispatcher until the window
        /// closes, then instructs the engine to quit with a zero (success)
        /// exit code.
        /// </summary>
        protected override void Run()
        {
            var app = new Application();
            AppResources.MergeInto(app);

            var viewModel = new InstallerViewModel(this, _command);
            var window = new MainWindow(viewModel);

            // Begin detection before showing the window so the UI can react
            // to DetectComplete as soon as it appears.
            this.Engine.Detect();

            app.Run(window);

            this.Engine.Quit(0);
        }

        /// <summary>
        /// Exposes the protected engine field to the view-model.
        /// </summary>
        internal IEngine Engine => this.engine;
    }
}