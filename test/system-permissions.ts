import test from 'ava';
import sinon from 'sinon';
import {app, shell} from './mocks/electron';
import {cancelScreenAccessWait, ensureScreenCapturePermissions} from '../main/common/system-permissions';

test.beforeEach(() => {
  shell.openExternal.resetHistory();
  app.quit.resetHistory();
});

test.afterEach.always(() => {
  cancelScreenAccessWait();
  sinon.restore();
});

test.serial('existing access keeps the selection and skips Settings', t => {
  const close = sinon.fake();
  const access = sinon.fake.returns(true);
  t.true(ensureScreenCapturePermissions(close, sinon.fake(), access));
  t.true(access.calledOnceWithExactly(false));
  t.false(close.called);
  t.false(shell.openExternal.called);
});

test.serial('Settings stays open with Kap running and a grant restores the selector once', t => {
  const clock = sinon.useFakeTimers();
  const close = sinon.fake();
  const reopen = sinon.fake();
  let granted = false;
  const access = (request: boolean) => {
    if (request) {
      t.true(close.calledOnce);
    }

    return granted;
  };
  t.false(ensureScreenCapturePermissions(close, reopen, access));
  t.true(shell.openExternal.calledOnceWithExactly('x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture'));
  clock.tick(3000);
  t.false(reopen.called);
  granted = true;
  clock.tick(3000);
  t.true(reopen.calledOnce);
  t.false(app.quit.called);
  t.is(clock.countTimers(), 0);
});

test.serial('a native grant restores the selector without opening Settings again', t => {
  const clock = sinon.useFakeTimers();
  const reopen = sinon.fake();
  const access = sinon.stub().returns(true);
  access.onFirstCall().returns(false);
  t.false(ensureScreenCapturePermissions(sinon.fake(), reopen, access));
  clock.tick(1000);
  t.true(reopen.calledOnce);
  t.false(shell.openExternal.called);
  t.false(app.quit.called);
});

test.serial('a restart requirement or denial leaves Kap running without polling forever', t => {
  const clock = sinon.useFakeTimers();
  const reopen = sinon.fake();
  t.false(ensureScreenCapturePermissions(sinon.fake(), reopen, () => false));
  clock.tick(120_000);
  t.false(reopen.called);
  t.false(app.quit.called);
  t.is(clock.countTimers(), 0);
});

test.serial('manual reopening cancels automatic restoration', t => {
  const clock = sinon.useFakeTimers();
  const reopen = sinon.fake();
  t.false(ensureScreenCapturePermissions(sinon.fake(), reopen, () => false));
  cancelScreenAccessWait();
  clock.tick(3000);
  t.false(reopen.called);
  t.is(clock.countTimers(), 0);
});
