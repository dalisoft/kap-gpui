import util from 'electron-util';
import execa from 'execa';
import moment from 'moment';
import PCancelable from 'p-cancelable';
import tempy from 'tempy';
import path from 'path';

import {track} from '../common/analytics';
import {conditionalArgs, extractProgressFromStderr} from './utils';
import {settings} from '../common/settings';

import ffmpegPath from '../utils/ffmpeg-path';

const gifsicle = require('gifsicle');
const gifsiclePath = util.fixPathForAsarUnpack(gifsicle);

enum Mode {
  convert,
  compress
}

const modes = new Map([
  [Mode.convert, ffmpegPath],
  [Mode.compress, gifsiclePath]
]);

export interface ProcessOptions {
  hardwareEncoder?: 'hevc' | 'h264';
  softwareEncoderArgs?: string[];
  hardwareDecode?: boolean;
  shouldTrack?: boolean;
  startTime?: number;
  endTime?: number;
  onProgress?: (progress: number, estimate?: string) => void;
}

const defaultProcessOptions = {
  shouldTrack: true
};

const createProcess = (mode: Mode) => {
  const program = modes.get(mode)!;

  // eslint-disable-next-line @typescript-eslint/promise-function-async
  return (outputPath: string, options: ProcessOptions, args: string[]) => {
    const {
      shouldTrack,
      startTime = 0,
      endTime = 0,
      onProgress
    } = {
      ...defaultProcessOptions,
      ...options
    };

    const modeName = Mode[mode];
    const trackConversionEvent = (eventName: string) => {
      if (shouldTrack) {
        track(`file/export/${modeName}/${eventName}`);
      }
    };

    return new PCancelable<string>((resolve, reject, onCancel) => {
      let canceled = false;
      let runner: execa.ExecaChildProcess;
      const durationMs = moment.duration(endTime - startTime, 'seconds').asMilliseconds();

      onCancel(() => {
        canceled = true;
        trackConversionEvent('canceled');
        runner.kill();
      });

      const decode = mode === Mode.convert && options.hardwareDecode && process.platform === 'darwin' && process.arch === 'arm64' && settings.get('hardwareDecode', true);
      const encode = process.platform === 'darwin' && options.hardwareEncoder;
      const run = (useDecode = decode, useEncode = encode, retry = false) => {
        // Only Kap-owned temporary outputs opt in. A failed decode can leave a partial file.
        // FFmpeg can otherwise continue after a failed frame and report success.
        // Stop at the first decode error so the software retry gets every frame.
        const flags = retry ? ['-y'] : (useDecode ? ['-xerror', '-hwaccel', 'videotoolbox'] : []);
        const encoderArgs = useEncode ?
          ['-c:v', `${useEncode}_videotoolbox`, '-allow_sw', '0', '-q:v', '50', '-g', '250'] :
          options.softwareEncoderArgs;
        const command = encoderArgs ? [...args.slice(0, -1), ...encoderArgs, outputPath] : args;
        const conversionStartTime = Date.now();
        runner = execa(program, [...flags, ...command]);
        runner.stderr?.setEncoding('utf8');
        runner.stderr?.on('data', data => {
          const progressData = extractProgressFromStderr(data, conversionStartTime, durationMs);
          if (!canceled && progressData) {
            onProgress?.(progressData.progress, progressData.estimate);
          }
        });

        runner.then(() => {
          if (canceled) {
            return;
          }

          trackConversionEvent('completed');
          resolve(outputPath);
        }, error => {
          if (canceled) {
            return;
          }

          if ((useDecode || useEncode) && error.exitCode !== undefined) {
            // A source can fail hardware decoding even when hardware encoding works.
            run(false, useDecode ? useEncode : false, true);
            return;
          }

          trackConversionEvent('failed');
          reject(error);
        });
      };

      run();
    });
  };
};

export const convert = createProcess(Mode.convert);
const compressFunction = createProcess(Mode.compress);

// eslint-disable-next-line @typescript-eslint/promise-function-async
export const compress = (outputPath: string, options: ProcessOptions, args: string[]) => {
  const useLossy = settings.get('lossyCompression', false);

  return compressFunction(
    outputPath,
    options,
    conditionalArgs(args, {args: ['--lossy=50'], if: useLossy})
  );
};

export const mute = PCancelable.fn(async (inputPath: string, onCancel: PCancelable.OnCancelFunction) => {
  const mutedPath = tempy.file({extension: path.extname(inputPath)});

  const converter = convert(mutedPath, {shouldTrack: false}, [
    '-i',
    inputPath,
    '-an',
    '-vcodec',
    'copy',
    mutedPath
  ]);

  onCancel(() => {
    converter.cancel();
  });

  return converter;
});
