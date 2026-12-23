// Negative control. Windows can load this DLL, but it is not a VST3: a scanner that
// reports a plug-in here has not looked for GetPluginFactory.
extern "C" __declspec(dllexport) int patchtray_not_a_plugin() { return 0; }
