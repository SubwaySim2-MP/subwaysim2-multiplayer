--
--
-- SubwaySim 2 Multiplayer
-- Module MPX_Job.lua
--
-- Runs one long job (the export) as a coroutine, a few milliseconds per frame, so
-- the game keeps responding. Inside the job, MPX_Job.step() hands control back to the
-- game once the frame's time budget is used up.
--
--
-- Author:	divadsn
-- Date:	19/12/2026
--
--

MPX_Job = MPX_Job or {};

MPX_Job.BUDGET		= 0.012;	-- seconds of work per frame
MPX_Job.current		= MPX_Job.current or nil;

local clock = os.clock;

--- the game's own debug library (the mod sandbox replaces `debug` with an empty table)
local function traceback(co, err)
	local gameGlobals = getmetatable(_G) ~= nil and getmetatable(_G).__index or nil;
	local dbg = type(gameGlobals) == "table" and rawget(gameGlobals, "debug") or nil;
	if type(dbg) == "table" and type(dbg.traceback) == "function" then
		return dbg.traceback(co, tostring(err));
	end;
	return tostring(err);
end;

function MPX_Job.isRunning()
	return MPX_Job.current ~= nil;
end;

--- starts fn(...) as the job; onDone(ok, resultOrError) runs when it ends
function MPX_Job.start(name, fn, onDone, ...)
	if MPX_Job.current ~= nil then
		return false;
	end;
	local args = { ... };
	MPX_Job.current = {
		name		= name,
		co			= coroutine.create(function() return fn(unpack(args)); end),
		onDone		= onDone,
		frameStart	= clock(),
		hold		= 0,
	};
	return true;
end;

--- runs fn(...) without yielding (while the game must not see a half-done change)
function MPX_Job.atomic(fn, ...)
	local job = MPX_Job.current;
	if job ~= nil then
		job.hold = job.hold + 1;
	end;
	local function pack(...)
		return { n = select("#", ...), ... };
	end;
	local result = pack(pcall(fn, ...));
	if job ~= nil then
		job.hold = job.hold - 1;
	end;
	return unpack(result, 1, result.n);
end;

--- call often inside the job: yields when this frame's budget is used
function MPX_Job.step()
	local job = MPX_Job.current;
	if job == nil or job.hold > 0 or coroutine.running() ~= job.co then
		return;
	end;
	if clock() - job.frameStart >= MPX_Job.BUDGET then
		coroutine.yield();
	end;
end;

function MPX_Job:updateNoPause(dt)
	local job = MPX_Job.current;
	if job == nil then
		return;
	end;
	job.frameStart = clock();
	local ok, result = coroutine.resume(job.co);
	if not ok then
		MPX_Job.current = nil;
		if job.onDone ~= nil then
			job.onDone(false, traceback(job.co, result));
		end;
	elseif coroutine.status(job.co) == "dead" then
		MPX_Job.current = nil;
		if job.onDone ~= nil then
			job.onDone(true, result);
		end;
	end;
end;

EventManager.addModListener(MPX_Job);
