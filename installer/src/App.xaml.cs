using System.Windows;

namespace PatchTrayInstaller
{
    /// <summary>
    /// Helper for loading the PatchTray installer resource dictionary
    /// (App.xaml) at runtime. The MBA is a library, so App.xaml is compiled
    /// as a Page/ResourceDictionary rather than an ApplicationDefinition.
    /// </summary>
    internal static class AppResources
    {
        /// <summary>
        /// Loads the App.xaml resource dictionary and merges it into the
        /// provided application's resources. Called once from
        /// <see cref="CustomBA.Run"/> before the main window is shown.
        /// </summary>
        public static void MergeInto(Application app)
        {
            // "pack://application:,,,/…" resolves against Application.ResourceAssembly,
            // which defaults to the entry assembly. Burn's dnchost loads this BA as a
            // library, so there may be no managed entry assembly to infer from — pin it
            // explicitly, and qualify the URI with the assembly name as well.
            Application.ResourceAssembly ??= typeof(AppResources).Assembly;

            var dict = new ResourceDictionary
            {
                Source = new System.Uri(
                    "pack://application:,,,/PatchTrayInstaller;component/App.xaml",
                    System.UriKind.Absolute),
            };
            app.Resources.MergedDictionaries.Add(dict);
        }
    }
}