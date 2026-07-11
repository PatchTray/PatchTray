using PatchTrayInstaller;
using WixToolset.Mba.Core;

// Marks this assembly as the managed bootstrapper application factory
// for the WiX Burn engine. The Burn host loads this assembly via
// bal:BAFactoryAssembly="yes" and instantiates CustomBAFactory, which in
// turn creates the CustomBA bootstrapper application.
[assembly: BootstrapperApplicationFactory(typeof(CustomBAFactory))]