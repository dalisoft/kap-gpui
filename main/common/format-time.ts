import moment from 'moment';

type Options = {showMilliseconds?: boolean; extra?: number};

const formatTime = (time: number, options: Options = {}) => {
  const durationFormatted = options.extra ?
    `  (${format(options.extra, options)})` :
    '';

  return `${format(time, options)}${durationFormatted}`;
};

const format = (time: number, {showMilliseconds}: Options) => {
  const hours = Math.floor(time / 3600);
  const prefix = hours ? `[${String(hours).padStart(2, '0')}]:m` : '';
  const formatString = `${prefix}m:ss${showMilliseconds ? '.SS' : ''}`;

  return moment.utc(0).add(time, 'seconds').format(formatString);
};

export default formatTime;
