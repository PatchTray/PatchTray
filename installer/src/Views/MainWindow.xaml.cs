using System.Windows;
using PatchTrayInstaller.ViewModels;

namespace PatchTrayInstaller
{
    /// <summary>
    /// Code-behind for the single-screen installer window. Receives the
    /// ViewModel from <see cref="CustomBA.Run"/> and sets it as DataContext,
    /// overriding the design-time placeholder declared in XAML.
    /// </summary>
    public partial class MainWindow : Window
    {
        public MainWindow()
        {
            InitializeComponent();
        }

        public MainWindow(InstallerViewModel viewModel)
            : this()
        {
            DataContext = viewModel;
        }
    }
}