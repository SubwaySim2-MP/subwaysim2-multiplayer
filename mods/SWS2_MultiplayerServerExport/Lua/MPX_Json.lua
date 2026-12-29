--
--
-- SubwaySim 2 Multiplayer
-- Module MPX_Json.lua
--
-- JSON encoding for the server export. Two flavours:
--   MPX_Json.encodeSorted(v)  plain Lua tables: a table with keys 1..n is an array,
--                             object keys are sorted (map export, stable diffs)
--   MPX_Json.encodeData(v)    values built by MPX_GameData: arrays are marked with
--                             MPX_Json.array(t), every other table is an object (so an
--                             empty table is {}), MPX_Json.NULL is null
-- Both call MPX_Job.step() while they work, so large files spread over frames.
--
--
-- Author:	divadsn
-- Date:	19/12/2026
--
--

MPX_Json = MPX_Json or {};

MPX_Json.NULL = MPX_Json.NULL or setmetatable({}, { __tostring = function() return "null"; end });
MPX_Json._arrays = MPX_Json._arrays or setmetatable({}, { __mode = "k" });

local NULL = MPX_Json.NULL;
local ARRAYS = MPX_Json._arrays;
local format, floor, abs = string.format, math.floor, math.abs;

--- marks t as a JSON array (for encodeData) and returns it
function MPX_Json.array(t)
	ARRAYS[t] = true;
	return t;
end;

function MPX_Json.isArray(t)
	return ARRAYS[t] == true;
end;

local ESCAPES = { ['"'] = '\\"', ["\\"] = "\\\\", ["\b"] = "\\b", ["\f"] = "\\f", ["\n"] = "\\n", ["\r"] = "\\r", ["\t"] = "\\t" };

local function encodeString(s)
	return '"' .. s:gsub('[%c"\\]', function(c)
		return ESCAPES[c] or format("\\u%04x", c:byte());
	end) .. '"';
end;

--- map export numbers: integers as such, else at most 3 decimals
local function encodeNumberShort(n)
	if n ~= n or n == math.huge or n == -math.huge then
		return "null";
	end;
	if n == floor(n) and abs(n) < 2^53 then
		return format("%d", n);
	end;
	local s = format("%.3f", n):gsub("0+$", ""):gsub("%.$", "");
	return s;
end;

--- game data numbers: exact (the shortest form that reads back as the same number)
local function encodeNumberExact(n)
	if n ~= n or n == math.huge or n == -math.huge then
		return "null";
	end;
	if n == floor(n) and abs(n) < 2^53 then
		return format("%d", n);
	end;
	local s = format("%.15g", n);
	if tonumber(s) ~= n then
		s = format("%.17g", n);
	end;
	return s;
end;

-- ---------------------------------------------------------------------------
-- encodeSorted
-- ---------------------------------------------------------------------------

local function plainArrayLength(t)
	local n = 0;
	for _ in pairs(t) do
		n = n + 1;
	end;
	for i = 1, n do
		if t[i] == nil then
			return nil;
		end;
	end;
	return n;
end;

local step = 0;

local function encodeSorted(v, out)
	local t = type(v);
	if t == "nil" then
		out[#out + 1] = "null";
	elseif t == "boolean" then
		out[#out + 1] = v and "true" or "false";
	elseif t == "number" then
		out[#out + 1] = encodeNumberShort(v);
	elseif t == "string" then
		out[#out + 1] = encodeString(v);
	elseif t == "table" then
		step = step + 1;
		if step % 256 == 0 then
			MPX_Job.step();
		end;
		local n = plainArrayLength(v);
		if n ~= nil and n > 0 then
			out[#out + 1] = "[";
			for i = 1, n do
				if i > 1 then
					out[#out + 1] = ",";
				end;
				encodeSorted(v[i], out);
			end;
			out[#out + 1] = "]";
		elseif n ~= nil then
			out[#out + 1] = "[]";
		else
			local keys, byString = {}, {};
			for k, val in pairs(v) do
				local ks = tostring(k);
				keys[#keys + 1] = ks;
				byString[ks] = val;
			end;
			table.sort(keys);
			out[#out + 1] = "{";
			for i, k in ipairs(keys) do
				if i > 1 then
					out[#out + 1] = ",";
				end;
				out[#out + 1] = encodeString(k);
				out[#out + 1] = ":";
				encodeSorted(byString[k], out);
			end;
			out[#out + 1] = "}";
		end;
	else
		out[#out + 1] = encodeString(tostring(v));
	end;
end;

function MPX_Json.encodeSorted(v)
	local out = {};
	encodeSorted(v, out);
	return table.concat(out);
end;

-- ---------------------------------------------------------------------------
-- encodeData
-- ---------------------------------------------------------------------------

local function encodeData(v, out, sortKeys)
	local t = type(v);
	if t == "nil" or v == NULL then
		out[#out + 1] = "null";
	elseif t == "boolean" then
		out[#out + 1] = v and "true" or "false";
	elseif t == "number" then
		out[#out + 1] = encodeNumberExact(v);
	elseif t == "string" then
		out[#out + 1] = encodeString(v);
	elseif t == "table" then
		step = step + 1;
		if step % 256 == 0 then
			MPX_Job.step();
		end;
		if ARRAYS[v] then
			out[#out + 1] = "[";
			for i = 1, #v do
				if i > 1 then
					out[#out + 1] = ",";
				end;
				encodeData(v[i], out, sortKeys);
			end;
			out[#out + 1] = "]";
		else
			out[#out + 1] = "{";
			local first = true;
			if sortKeys then
				local keys = {};
				for k in pairs(v) do
					keys[#keys + 1] = k;
				end;
				table.sort(keys);
				for _, k in ipairs(keys) do
					if not first then
						out[#out + 1] = ",";
					end;
					first = false;
					out[#out + 1] = encodeString(k);
					out[#out + 1] = ":";
					encodeData(v[k], out, sortKeys);
				end;
			else
				for k, val in pairs(v) do
					if not first then
						out[#out + 1] = ",";
					end;
					first = false;
					out[#out + 1] = encodeString(tostring(k));
					out[#out + 1] = ":";
					encodeData(val, out, sortKeys);
				end;
			end;
			out[#out + 1] = "}";
		end;
	else
		out[#out + 1] = encodeString(tostring(v));
	end;
end;

--- sortKeys: object keys sorted (all keys must be strings, as MPX_GameData makes them).
--- firstKeys: for a top-level object, these keys come first, in this order (the servers
--- read "format", "version", "mapName" and "levelName" from the start of the file).
function MPX_Json.encodeData(v, sortKeys, firstKeys)
	local out = {};
	if firstKeys ~= nil and type(v) == "table" and not ARRAYS[v] then
		local first, done = true, {};
		out[#out + 1] = "{";
		for _, k in ipairs(firstKeys) do
			if v[k] ~= nil then
				if not first then
					out[#out + 1] = ",";
				end;
				first = false;
				done[k] = true;
				out[#out + 1] = encodeString(k);
				out[#out + 1] = ":";
				encodeData(v[k], out, sortKeys);
			end;
		end;
		for k, val in pairs(v) do
			if not done[k] then
				if not first then
					out[#out + 1] = ",";
				end;
				first = false;
				out[#out + 1] = encodeString(tostring(k));
				out[#out + 1] = ":";
				encodeData(val, out, sortKeys);
			end;
		end;
		out[#out + 1] = "}";
	else
		encodeData(v, out, sortKeys);
	end;
	return table.concat(out);
end;
