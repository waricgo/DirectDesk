const path = require('path');
const fs = require('fs');
const { rcedit } = require('rcedit');

async function stampExe(targetExe) {
  const absExe = path.resolve(targetExe);
  const iconPath = path.resolve(__dirname, '..', 'build', 'icon.ico');
  const pkg = JSON.parse(fs.readFileSync(path.resolve(__dirname, '..', 'package.json'), 'utf8'));

  if (!fs.existsSync(absExe)) {
    throw new Error(`Target EXE not found: ${absExe}`);
  }
  if (!fs.existsSync(iconPath)) {
    throw new Error(`Icon not found: ${iconPath}`);
  }

  await rcedit(absExe, {
    icon: iconPath,
    'version-string': {
      ProductName: 'DirectDesk',
      FileDescription: 'DirectDesk P2P Remote Access',
      CompanyName: 'DirectDesk',
      OriginalFilename: path.basename(absExe),
    },
    'product-version': pkg.version.split('-')[0],
    'file-version': pkg.version.split('-')[0],
  });
  console.log(`Embedded icon.ico into ${absExe}`);
}

if (require.main === module) {
  const target = process.argv[2];
  if (!target) {
    console.error('Usage: node scripts/apply-exe-icon.js <path-to-exe>');
    process.exit(1);
  }
  stampExe(target).catch((err) => {
    console.error(err);
    process.exit(1);
  });
}

module.exports = { stampExe };
