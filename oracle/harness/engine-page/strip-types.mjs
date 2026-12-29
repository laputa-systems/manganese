import {stripTypeScriptTypes} from 'node:module';
import {readFileSync} from 'node:fs';
process.stdout.write(stripTypeScriptTypes(readFileSync(0, 'utf8')));
