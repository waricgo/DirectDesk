const path = require('path');
const { stampExe } = require('./apply-exe-icon');

exports.default = async function afterPack(context) {
  if (context.electronPlatformName !== 'win32') return;
  const exePath = path.join(context.appOutDir, `${context.packager.appInfo.productFilename}.exe`);
  await stampExe(exePath);
};
