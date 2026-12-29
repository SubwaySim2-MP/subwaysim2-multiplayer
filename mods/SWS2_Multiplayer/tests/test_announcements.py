"""Test of the announcements of player trains (Lua/MP_Announcements.lua).

Two games, each a Lua of its own with its own announcement mods: the driver's (player 5) and
a listener's (player 9), whose puppet was spawned from the other end. What the driver's train
announces goes through the driver's MP_Vehicle.report, the wire and the listener's
MP_Vehicle.receive; checked is what the listener's audio components are told to play.

  - each way vehicles announce: AnnouncementSpeakers, the PIS, and devices of mods that play on
    the train's components themselves (a made-up one, the PCM8000 and the MMS of the Gesamt mod):
    sent, played, and the puppet's own silent
  - different announcement mods, sets and versions on both sides
  - anything another player could send: no error, no path played that isn't this game's own
  - AI trains and trains handed back announce by themselves

It runs on a model of the game's classes. With the game's Lua (MP_GAME_LUA, as test_signals)
the same runs on the game's real AnnouncementData, AnnouncementSpeakers and PIS, every
announcement of the game's own data and of the mods next to it is looked up, and the trains' own
scripts run through stops, departures and button presses: what they announce by themselves and
what the driver triggers both come from the driver's game.

  pip install lupa
  python tests/test_announcements.py [model] [game] [trains] [data]		(some parts only)
"""
import glob
import os
import random
import re
import sys

from lupa import luajit21 as lj

import codec as P
from codec import LUA_DIR, load_patches

GAME_LUA = os.environ.get("MP_GAME_LUA", "")
CORE = os.path.join(GAME_LUA, "..", "..", "Plugins", "SubwaySim_Content") if GAME_LUA else ""
EXTERN = os.path.join(GAME_LUA, "..", "..", "..", "..", "Plugins", "SubwaySim_Extern") if GAME_LUA else ""

BASE = r'''
clock = 0
logs = {}
function getTime() return clock end
function printf(...) end
function debugprint(...) end
function ifelse(c, a, b) if c then return a end return b end
function getNoNil(a, b) if a == nil then return b end return a end
function clamp01(v) return math.max(0, math.min(1, v)) end
MP_Net = { now = function() return clock end, log = function(...) table.insert(logs, string.format(...)) end }
MP_Gate = { addListener = function() end }
MP_Doors = { frameFor = function() return -1 end }		-- the puppet was spawned from the other end

function Class(name, class, parent)
  local c = class or {}
  c._mt = { __index = c }
  c.className = name
  c.emptyNew = function(self) return setmetatable({}, c._mt) end
  c.parentClass = function() return parent end
  c.inheritsFrom = function(self, other)
    return self == other or getmetatable(self) == other._mt or parent ~= nil and (parent == other or parent:inheritsFrom(other))
  end
  if parent ~= nil then setmetatable(c, { __index = parent }) end
  return c
end
SavegameUtil = setmetatable({}, { __index = function() return function() end end })
TableUtil = {
  shallowCopy = function(t) if t == nil then return nil end local o = {} for k, v in pairs(t) do o[k] = v end return o end,
  isEmpty = function(t) return t == nil or next(t) == nil end,
  containsValue = function(t, v) for _, x in pairs(t) do if x == v then return true end end return false end,
  findIndex = function(t, v) for i, x in ipairs(t) do if x == v then return i end end end,
  copyAndInsert = function(from, to) for _, v in ipairs(from) do table.insert(to, v) end return to end,
}
ModUtil = { getModPrefix = function(name) return "mods." .. name end }
RVDM_DoorSide = { Left = -1, Right = 1 }
delayed = {}
EventManager = { addModListener = function() end, removeListeners = function() end,
  addDelayedCall = function(o, delay, f) table.insert(delayed, f) end }
function runDelayed() local d = delayed delayed = {} for _, f in ipairs(d) do f() end end

-- the native side: what is played where. missing: paths this game's files don't have
heard, params, missing, sounds2D = {}, {}, {}, 0
bodies, active, stops = {}, {}, {}		-- by component; stops: how often each was stopped
Object = { isValid = function(id) return id ~= nil end, getName = function(id) return id:match(":(.*)$") end }
Actor = { getSceneComponent = function(body, name)
  if not body[name] then return nil end
  bodies[body.car .. ":" .. name] = body
  return body.car .. ":" .. name
end }
SceneComponent = { setActive = function(id, on) active[id] = on end, getActor = function(id) return bodies[id] end }
GameplayStatics = { playSound2D = function() sounds2D = sounds2D + 1 end }
-- as the engine: "Object with id %d does not have the expected type"
local function isAudio(id) if id:find("Mesh") then error("not an AudioComponent: " .. id) end end
local function setting(id, name, v) isAudio(id); params[id .. "." .. name] = v end
AudioComponent = {
  setFloatParameter = setting, setIntParameter = setting, setBoolParameter = setting,
  clearObjectArrayParameter = function(id) isAudio(id); params[id] = nil end,
  setObjectArrayParameter = function(id, name, paths)
    isAudio(id)
    params[id] = table.concat(paths, " ")
    local lengths = {}
    for _, p in ipairs(paths) do assert(type(p) == "string"); if not missing[p] then table.insert(lengths, 1) end end
    return #lengths, lengths
  end,
  setTriggerParameter = function(id, name)
    isAudio(id)
    if name == "PlayAnnouncement" then table.insert(heard, id .. " " .. params[id])
    elseif name == "StopAnnouncement" then stops[id] = (stops[id] or 0) + 1 end
  end,
}

contents = { fb7Routes = {}, ibisRoutes = {}, hhaIbisRoutes = {} }
g_contentManager = { registerContentType = function() end,
  getDataTables = function(self, contentType) return contents[contentType] end,
  addContent = function(self, t) contents[t.contentType][t.contentName] = t end }
function addMod(name, t)
  t.contentName = "mods." .. name .. "." .. t.contentName; t.modName = "mods." .. name
  contents[t.contentType][t.contentName] = t
end
-- as main.lua: a sandbox per mod, kept under its name
function newMod(name)
  local mod = setmetatable({ g_contentManager = {} }, { __index = _G })
  mod._G, _G[name] = mod, mod
  return mod
end
g_controlCenter = { isFastForwarding = false, getTime = function() return clock end }
'''

# the parts of the game's classes that matter here
MODEL = r'''
EAnnouncementSpeaker = { Outside = "outside", Cab = "cab", Inside = "inside" }
EAnnouncementPriority = { Normal = 2, Background = 1, Interrupt = 3 }
AnnouncementData = { EXIT_SIDE = "#ExitSide", DEFAULT_DELAY = 0.1, chosen = {}, merged = {} }
local AD = AnnouncementData
function AD._getSortedTables(contentType, mapName)
  local out = {}
  for _, t in pairs(contents[contentType]) do if t.map == mapName then table.insert(out, t) end end
  table.sort(out, function(a, b)
    if (a.modName == nil) ~= (b.modName == nil) then return a.modName == nil end
    return a.contentName < b.contentName
  end)
  return out
end
local BY_KEY = { routes = true, lines = true, manualAnnouncements = true, announcementSets = true }
function AD._merge(into, t)
  for key, v in pairs(t) do
    if BY_KEY[key] then
      into[key] = into[key] or {}
      for k, e in pairs(v) do into[key][k] = e end
    elseif key ~= "contentName" and key ~= "modName" then into[key] = v end
  end
end
function AD.get(contentType)
  local data = AD.merged[contentType]
  if data == nil then
    local tables = AD._getSortedTables(contentType, g_scenario.mapName)
    if #tables == 0 then return nil end
    data = { announcementSets = {}, setVariants = {} }
    for _, t in ipairs(tables) do AD._merge(data, t) end
    AD.merged[contentType] = data
  end
  return AD._getVariant(data, (data.activeSetIds or {})[""] or 0)
end
function AD._getVariant(data, id)
  if data.setVariants[id] == nil then
    local v = {}
    for key, value in pairs(data) do v[key] = BY_KEY[key] and TableUtil.shallowCopy(value) or value end
    v.setVariants = nil
    local set = data.announcementSets[id]
    if set ~= nil and set.overrides ~= nil then AD._merge(v, set.overrides) end
    v.activeSetId, v.variantOf = id, data
    data.setVariants[id] = v
  end
  return data.setVariants[id]
end
function AD._resolvePart(set, part, speaker)
  if set.clips ~= nil and set.clips[part] ~= nil then return set.clips[part] end
  if part:find("/", 1, true) then return part end
  return (set[speaker] or set.inside or "") .. part .. "." .. part
end
function AD.resolve(data, sequence, speaker, exitSide)
  local paths, output = {}, { audioComponent = (data.audioComponents or {})[speaker], volume = 1 }
  if sequence == nil then return paths, 0.1, output end
  local set = data.announcementSets[data.activeSetId]
  if set == nil then return paths, 0.1, output end
  for _, part in ipairs(sequence) do
    if part == AD.EXIT_SIDE then
      for _, p in ipairs(exitSide == -1 and data.exitLeft or exitSide == 1 and data.exitRight or {}) do table.insert(paths, AD._resolvePart(set, p, speaker)) end
    else table.insert(paths, AD._resolvePart(set, part, speaker)) end
  end
  return paths, sequence.delay or data.delay or 0.1, output
end
function AD.playOnTrain(data, sequence, speakers, composition, cabVehicle, exitSide)
  for _, speaker in ipairs(speakers) do
    local paths, delay, output = AD.resolve(data, sequence, speaker, exitSide)
    AnnouncementSpeakers.playOnTrain(composition, speaker, paths, delay, nil, cabVehicle, false, output)
  end
end
AnnouncementSpeakers = Class("AnnouncementSpeakers")
function AnnouncementSpeakers:new(vehicle)
  local s = AnnouncementSpeakers:emptyNew()
  s.vehicle, s.queue, s.names = vehicle, {}, vehicle.dataTable.announcementSpeakers
  return s
end
function AnnouncementSpeakers:hasSpeaker(speaker) return self.names[speaker] ~= nil end
function AnnouncementSpeakers:_playNext()
  local item = table.remove(self.queue, 1)
  self.playing = item
  if item == nil then return end
  local id = Actor.getSceneComponent(self.vehicle.vehicleBody, self.names[item.speaker])
  local length = AudioComponent.setObjectArrayParameter(id, "AnnouncementArray", item.paths)
  AudioComponent.setTriggerParameter(id, "PlayAnnouncement")
  item.till = clock + length
  if item.onStarted then item.onStarted() end
end
function AnnouncementSpeakers:_stopChannel() end
function AnnouncementSpeakers:update()
  if self.playing ~= nil and self.playing.till <= clock then self.playing = nil end
  if self.playing == nil then self:_playNext() end
end
function AnnouncementSpeakers.playOnTrain(composition, speaker, paths, delay, onCompleted, cabVehicle, priority, output, onStarted)
  if #paths == 0 then return false end
  if cabVehicle == nil then local cab = composition:getActiveCab(); cabVehicle = cab and cab:getVehicle() end
  local played = false
  for _, v in ipairs(speaker == "cab" and { cabVehicle } or composition:getControlGroup(cabVehicle)) do
    local s = v:getComponent(AnnouncementSpeakers)
    if s ~= nil and s:hasSpeaker(speaker) then
      table.insert(s.queue, { speaker = speaker, paths = TableUtil.shallowCopy(paths), onStarted = not played and onStarted or nil })
      if s.playing == nil then s:_playNext() end
      played = true
    end
  end
  return played
end
PIS = Class("PIS")
function PIS:new(vehicle) local p = PIS:emptyNew(); p.vehicle, p._enqueuedAnnouncements = vehicle, {}; return p end
function PIS:enqueueAnnouncement(a, skipQueue)
  if TableUtil.containsValue(self._enqueuedAnnouncements, a) then return end
  if self.playing ~= nil then table.insert(self._enqueuedAnnouncements, a) return end
  self.playing = a
  self:_playNextAudio()
end
function PIS:_playNextAudio()
  local id = Actor.getSceneComponent(self.vehicle.vehicleBody, "PIS_Audio")
  AudioComponent.setObjectArrayParameter(id, "AnnouncementArray", self.playing.audioPaths)
  AudioComponent.setTriggerParameter(id, "PlayAnnouncement")
end
function PIS:stopAnnouncementAudio() end
function PIS:finish() self.playing = nil end
'''

# after the game's PIS: what the test needs of it
REAL_PIS = r'''
function newPIS(vehicle)
  local p = PIS:new(vehicle)
  p.audioComponentId = vehicle.vehicleBody.car .. ":PIS_Audio"
  return p
end
function PIS:finish() self.audioPlayingUntil = -1; self.playingAnnouncement = nil; self._enqueuedAnnouncements = {} end
'''

GESAMT = r'''
-- the two devices of the Gesamt mod, in its sandbox: the parts that play
local mod = newMod("UBahnSimBerlin_Gesamt")
local OUT = "/UBahnSimBerlin_Gesamt/Audio/Ansagen/F/Außen/"
mod.PCM8000_Routes = { BASE_PATH = OUT, BASE_PATH_FS = "/UBahnSimBerlin_Gesamt/Audio/Ansagen/F/Führerstand/",
  BASE_PATH_INT = "/UBahnSimBerlin_Gesamt/Audio/Ansagen/F/Innen/", ANN_ZP = OUT .. "Zurückbleiben_bitte.Zurückbleiben_bitte",
  ROUTES = { [899] = { startAnns = { A = OUT .. "U8_PB.U8_PB" }, stations = { { key = "Bo", ann = OUT .. "Bo.Bo" } } } } }
mod.PCM8000_Audio = { COMPONENT_PIS = "PIS_Audio", COMPONENT_FS = "PIS_AudioFS", COMPONENT_INT = "PIS_AudioInt" }
mod.PCM8000 = Class("PCM8000")
local function stop(id)
  AudioComponent.setTriggerParameter(id, "StopAnnouncement")
  AudioComponent.clearObjectArrayParameter(id, "AnnouncementArray")
  SceneComponent.setActive(id, false)
end
function mod.PCM8000:_playAnnouncementComponentOnVehicle(vehicle, name, path, volume)
  local id = Actor.getSceneComponent(vehicle.vehicleBody, name)
  if id == nil then return false end
  stop(id)
  SceneComponent.setActive(id, true)
  AudioComponent.setObjectArrayParameter(id, "AnnouncementArray", { path })
  if volume ~= nil then AudioComponent.setFloatParameter(id, "KontrLsp", volume); AudioComponent.setFloatParameter(id, "KontrPitch", self._kontrPitch) end
  AudioComponent.setTriggerParameter(id, "PlayAnnouncement")
  return true
end
mod.MMS = Class("MMS")
mod.MMS.ROUTES = { [8] = { { stations = { { key = "Bo", ann = "/UBahnSimBerlin_Gesamt/Audio/Ansagen/H/Außen/H97/Bo.Bo" } }, zpAnn = "Zurückbleiben_bitte.Zurückbleiben_bitte" } } }
function mod.MMS:_resolveAnnRaw(ann) if type(ann) == "table" then return ann[self.dir or "A"] end return ann end
function mod.MMS:_playAnnouncementAllChannels(ann, delay)
  local file = self:_resolveAnnRaw(ann):match("([^/]+)$")
  for _, v in ipairs(self.vehicle:getTrainComposition():getVehicles()) do
    for name, base in pairs({ PIS_Audio_In = "Innen/", PIS_Audio_Out = "Außen/H01/" }) do
      local id = Actor.getSceneComponent(v.vehicleBody, name)
      stop(id)
      SceneComponent.setActive(id, true)
      AudioComponent.setFloatParameter(id, "PlayGain", 0.8)		-- before the clips
      AudioComponent.setObjectArrayParameter(id, "AnnouncementArray", { "/UBahnSimBerlin_Gesamt/Audio/Ansagen/H/" .. base .. file })
      AudioComponent.setTriggerParameter(id, "PlayAnnouncement")
    end
  end
  return true, clock + 1
end
'''

# what the devices need of the rest of the mod, for the model and for the mod's real files
GESAMT_REST = r'''
local mod = UBahnSimBerlin_Gesamt
mod.PCM8000.ANN_AUDIO_TAIL = 0.1
function mod.PCM8000.getTrainState(c) c.pcmState = c.pcmState or {}; return c.pcmState end
function mod.PCM8000:_getFSVolume() return self.volume or 0.5 end
function mod.PCM8000:_pcmOnAnnouncement() end
-- as PCM8000_Audio.lua
function pcmPlay3D(pcm, clip)
  local r = mod.PCM8000_Routes
  local any = false
  for _, v in ipairs(pcm.vehicle:getTrainComposition():getVehicles()) do
    any = pcm:_playAnnouncementComponentOnVehicle(v, "PIS_Audio", r.BASE_PATH .. clip, nil) or any
    any = pcm:_playAnnouncementComponentOnVehicle(v, "PIS_AudioInt", r.BASE_PATH_INT .. clip, nil) or any
    any = pcm:_playAnnouncementComponentOnVehicle(v, "PIS_AudioFS", r.BASE_PATH_FS .. clip, pcm:_getFSVolume()) or any
  end
  if not any then GameplayStatics.playSound2D() end
end
function pcmPlayFS(pcm, clip)
  for _, v in ipairs(pcm.vehicle:getTrainComposition():getVehicles()) do
    pcm:_playAnnouncementComponentOnVehicle(v, "PIS_AudioFS", mod.PCM8000_Routes.BASE_PATH_FS .. clip, pcm:_getFSVolume())
  end
end
'''

# a mod nobody has heard of: a device that plays on components with names of its own
UNKNOWN = r'''
local mod = newMod("SomeVehicleMod")
mod.Player = Class("Player")
function mod.Player:play(clips, settings, only)
  for _, v in ipairs(train.vehicles) do
    if only == nil or only == v.number then
      local id = Actor.getSceneComponent(v.vehicleBody, "Dach-Lautsprecher_Süd")
      self:stop(v)
      SceneComponent.setActive(id, true)
      AudioComponent.setBoolParameter(id, "Echo", settings.Echo == true)
      AudioComponent.setObjectArrayParameter(id, "AnnouncementArray", clips)
      AudioComponent.setFloatParameter(id, "Loudness", settings.Loudness or 1)
      AudioComponent.setIntParameter(id, "Voice", settings.Voice or 0)
      AudioComponent.setTriggerParameter(id, "PlayAnnouncement")
    end
  end
end
function mod.Player:stop(v)
  local id = Actor.getSceneComponent(v.vehicleBody, "Dach-Lautsprecher_Süd")
  AudioComponent.setTriggerParameter(id, "StopAnnouncement")
  AudioComponent.clearObjectArrayParameter(id, "AnnouncementArray")
  SceneComponent.setActive(id, false)
end
function mod.Player:loudness(v, value) AudioComponent.setFloatParameter(Actor.getSceneComponent(v.vehicleBody, "Dach-Lautsprecher_Süd"), "Loudness", value) end
player = mod.Player:emptyNew()
'''

DATA = r'''
local BASE = "/Base/Ann/"
contents.fb7Routes.Berlin_FB7 = { contentType = "fb7Routes", contentName = "Berlin_FB7", map = "Berlin", delay = 1.2,
  audioComponents = { outside = "PIS_Audio_Ext", inside = "PIS_Audio_Int", cab = "PIS_Audio_Cab" },
  announcementSets = { [0] = { name = "Standard", inside = BASE, outside = BASE, cab = BASE, clips = { Gong = "/Base/Gong.Gong" } } },
  exitLeft = {}, exitRight = { "ExitRight" }, zpAnn = { "DoNotEnter" }, endAnn = { "Termination" },
  routes = { [1710] = { line = "U1", cabAnn = { A = { "Dest_U" }, B = { "Dest_WA" } }, etAnn = { A = { "Dest_U" }, B = { "Dest_WA" } },
    stations = { { key = "WA", A = { "Gong", "St_WA", "#ExitSide" }, B = { "Gong", "St_WA", "Termination" } },
                 { key = "Kbo", A = { "Gong", "St_Kbo", "#ExitSide" }, B = { "Gong", "St_Kbo", "#ExitSide" } } } } } }
contents.hhaIbisRoutes.Hamburg_IBIS = { contentType = "hhaIbisRoutes", contentName = "Hamburg_IBIS", map = "Berlin", delay = 0.1,
  audioComponents = { inside = "PIS_Audio_Int" },
  announcementSets = { [0] = { name = "Standard", inside = "/HH/", outside = "/HH/", cab = "/HH/", clips = {} } },
  exitLeft = { "L" }, exitRight = { "R" }, zpAnn = { "DIS-SON" },
  manualAnnouncements = { Terminus = { passengersLeave = true, parts = { "END-SON-1" } }, Ke = { parts = { "BA-SON-KE" } } },
  lines = { U3 = { branches = { { { key = "SL", A = { "SL" }, B = { "SL" }, terminusB = { "SL", "END-SON-1" } },
                                  { key = "BA", A = { "BA", "#ExitSide" }, B = { "BA" } }, { key = "SL", A = { "SL-again" }, B = { "SL" } } } } } } }
g_scenario = { mapName = "Berlin", map = { stations = { FA = { pisData = { announcements = { "/HH/AL/FA.FA" }, announcementsByLine = { U1 = { "/HH/AL/U1.U1" } } } } } } }
'''

# two sets for the FB7 as the BVG mod has them: own routes, a sequence the game doesn't have
VOICES = r'''
addMod("Voices", { contentType = "fb7Routes", contentName = "FB7", map = "Berlin", announcementSets = {
  [1] = { name = "P", inside = "/Voices/P/In/", outside = "/Voices/P/Out/", overrides = { zpAnn = { "Zurück" }, notOutAnn = { "StayIn" },
    routes = { [1710] = { cabAnn = { A = { "U1_U" }, B = { "U1_WA" } }, etAnn = { A = { "U1_U" }, B = { "U1_WA" } },
      stations = { { key = "WA", A = { "WA" }, B = { "WA_End" } }, { key = "Kbo", A = { "Kbo" }, B = { "Kbo" } } } } } } },
  %s } })
'''
VOICES_2 = r'''[2] = { name = "H", inside = "/Voices/H/In/", outside = "/Voices/H/Out/", overrides = { zpAnn = { "Zurück" } } },'''
VOICES_NEW = VOICES.replace("[1710] =", "[9999] = { etAnn = { A = { \"New\" } }, stations = {} }, [1710] =")
OTHER_MOD = r'''
addMod("Another", { contentType = "fb7Routes", contentName = "FB7", map = "Berlin",
  announcementSets = { [1] = { name = "X", inside = "/Another/", outside = "/Another/" } } })
'''

TRAIN = r'''
local NAMES = { "PIS_Audio", "PIS_Audio_Ext", "PIS_Audio_Int", "PIS_Audio_Cab", "PIS_AudioInt", "PIS_AudioFS", "PIS_Audio_In", "PIS_Audio_Out",
  "PIS_Audio_FS", "Dach-Lautsprecher_Süd", "Cab_Mesh" }
local gesamt = UBahnSimBerlin_Gesamt
-- cars by their physical number; order: how this game counts them; kind: how it announces
function makeTrain(order, kind, isAI)
  local c = { vehicles = {} }
  function c:getVehicles() return self.vehicles end
  function c:getVehicleCount() return #self.vehicles end
  function c:getVehicleByIndex(i) return self.vehicles[i] end
  function c:getControlGroup() return self.vehicles end
  function c:getActiveCab() return self.activeCab end
  function c:foreachVehicle(f) for _, v in ipairs(self.vehicles) do f(v) end end
  for _, number in ipairs(order) do
    local body = { car = "car" .. number }
    for _, name in ipairs(NAMES) do body[name] = true end
    local v = { vehicleBody = body, number = number, components = {}, contentName = "Test", isAI = isAI, dataTable = {
      PIS = { audioComponent = "PIS_Audio", announcementBell = { "/Car/Bell.Bell" }, announcementNextStop = { "/Car/Next.Next" }, announcementTerminus = {} },
      announcementSpeakers = { inside = "PIS_Audio_Int", outside = "PIS_Audio_Ext", cab = "PIS_Audio_Cab" } } }
    function v:getTrainComposition() return c end
    function v:getComponent(class) return self.components[class] end
    function v:getOrientation() return order[1] == 1 and 1 or -1 end
    function v:getIsAIControlled() return self.isAI end
    if kind == "speakers" then v.components[AnnouncementSpeakers] = AnnouncementSpeakers:new(v) end
    v.components[PIS] = (newPIS or function(x) return PIS:new(x) end)(v)
    local cab = { cabOrientation = 1, interactables = {}, modules = {} }
    function cab:getVehicle() return v end
    function cab:getModule(class) for _, m in ipairs(self.modules) do if getmetatable(m) == class._mt then return m end end end
    function cab:getInteractableOfClass() return nil end
    if kind == "pcm" or kind == "mms" then
      local class = kind == "pcm" and gesamt.PCM8000 or gesamt.MMS
      cab.modules[1] = class:emptyNew()
      cab.modules[1].vehicle, cab.modules[1].cab, cab.modules[1]._kontrPitch = v, cab, 0
      cab.modules[1]._announcementAudioPlaying = {}
      cab.modules[1].audioInComponentName, cab.modules[1].audioOutComponentName, cab.modules[1].audioFSComponentName = "PIS_Audio_In", "PIS_Audio_Out", "PIS_Audio_FS"
    end
    v.cabs = { cab }
    table.insert(c.vehicles, v)
  end
  return c
end
function byNumber(c, n) for _, v in ipairs(c.vehicles) do if v.number == n then return v end end end
function moduleOf(c, n) return byNumber(c, n).cabs[1].modules[1] end

function driverGame(kind)
  train = makeTrain({ 1, 2, 3 }, kind, false)
  train.activeCab = byNumber(train, 1).cabs[1]
  MP_Session = { state = "connected", server = { playerId = 5 } }
  MP_World, MP_Puppets = { trains = {} }, { puppets = {}, isActive = function() return true end }
  MP_Takeover = { driving = { trainId = 7, composition = train } }
end
function listenerGame(kind)
  train = makeTrain({ 3, 2, 1 }, kind, true)
  train.mpTrainId = 7
  train.activeCab = byNumber(train, 1).cabs[1]
  MP_Session = { state = "connected", server = { playerId = 9 } }
  world = { id = 7, driverId = 5 }
  MP_World, MP_Takeover = { trains = { [7] = world } }, {}
  MP_Puppets = { puppets = { [7] = { composition = train, controller = { trainComposition = train } } }, isActive = function() return true end }
end
-- time goes on in both games
function advance(dt)
  clock = clock + dt
  for _, v in ipairs(train.vehicles) do
    local s = v.components[AnnouncementSpeakers]
    if s ~= nil then s:update(dt) end
  end
  MP_Announcements.update()
end
function finishAll()
  for i = 1, 20 do advance(30) end
  for _, v in ipairs(train.vehicles) do v.components[PIS]:finish() end
  heard, logs = {}, {}
end
function report() local out = {} MP_Vehicle.report(MP_Takeover.driving, function(d) if d.level == 3 then table.insert(out, d) end end) return out end
-- what the vehicles do
function announce(contentType, sequence, speakers, side)
  AnnouncementData.playOnTrain(AnnouncementData.get(contentType), sequence(AnnouncementData.get(contentType)), speakers, train, train.vehicles[1], side)
end
function chooseSet(contentType, id)
  local data = AnnouncementData.get(contentType)
  data = data.variantOf or data
  data.activeSetIds = data.activeSetIds or {}
  data.activeSetIds[""] = id
end
'''

# what the trains' own scripts need of the train: doors, speed, the lever
RIDE = r'''
doorsReleased, speed, lever = false, 0, 0
MapBerlin = {}
Berlin_PIS = Berlin_PIS or {}
local anything = { __index = function() return function() end end }
MaterialInstanceDynamic = setmetatable({}, anything)
DoorManager = {}
local doors = setmetatable({ areDoorsUnlocked = function() return doorsReleased end, areDoorsClosed = function() return not doorsReleased end,
  doors = {}, allPassengersLeave = function() end }, nil)
AnnouncementData.isSwitchSetKeyPressed = function() return false end
TableUtil.reverse = TableUtil.reverse or function(t) local o = {} for i = #t, 1, -1 do o[#o + 1] = t[i] end return o end
g_controlCenter.getFrameCount = function() frame = (frame or 0) + 1 return frame end
function prepareRide()
  function train:foreachControlGroupVehicle(_, f) for _, v in ipairs(self.vehicles) do f(v) end end
  function train:getIsPlayerInCab() return not self.vehicles[1].isAI end
  function train:getIsAIControlled() return self.vehicles[1].isAI end
  for _, v in ipairs(train.vehicles) do
    v.components[DoorManager] = doors
    function v:getCurrentWheelSpeed() return speed / 3.6 end
    function v:callEvent() end
    v.cabs[1].getInteractableOfClass = function() return { getRawValue = function() return lever end } end
  end
end
-- a timetable: stations by their short names; every platform is on the right
function makeTimetable(line, ...)
  local stops = {}
  for i, key in ipairs({ ... }) do
    stops[i] = { platform = 1, direction = 1, openDoors = true, station = { nameShort = key,
      getPlatform = function() return { platformSide = 1 } end, getPlatformSide = function() return 1 end } }
  end
  return { line = line, getNumStops = function() return #stops end, getStop = function(_, i) return stops[i] end,
    getFirstPassengerStop = function() return stops[1] end, getLastPassengerStop = function() return stops[#stops] end }
end
device = nil
function ride(dt)
  if device ~= nil then device(dt) end
  advance(dt)
end
'''

ELA_CAB = r'''
local cab = byNumber(train, 1).cabs[1]
Berlin_ELA.class = function() return Berlin_ELA end
ela = Berlin_ELA:new(cab, cab:getVehicle(), { ELADevice = { announcementPool = "A3L92" } })
ela._restoreDisplays, ela.elaSpeakerActive = false, true
ela._canUseOperationalControls = function() return true end
ela._getLeverRaw = function() return lever end
ela.activeCode, ela.activeDirection, ela.routeConfirmed, ela.autoMode, ela.mode = 1710, "A", true, true, EBerlinELAMode.RouteReady
ela.timetablePIS = makeTimetable("U1", "WA", "S", "Gr")
device = function(dt) ela:_tick(dt) end
'''

HK_CAB = r'''
local cab = byNumber(train, 1).cabs[1]
mms = HK_MMS:emptyNew()
mms.cab, mms.vehicle, mms.MMSData, mms.isOn, mms.isLoading, mms._doorSeq = cab, cab:getVehicle(), {}, true, false, 0
mms:resetRoute()
mms.doorsUnlocked, mms.lastDoorUnlockTime, mms.stationControlActive, mms.windowId, mms._restoreDisplays = false, -999, false, 0, false
-- only what the passengers see; the announcements are the script's own
mms._setDisplayMode = function(self, mode) self.displayMode = mode end
mms._updateExitArrow = function() end
local codes = {}
for code, route in pairs(HK_MMS.getData().routes) do if route.doorAnn ~= nil and #route.stations > 3 then table.insert(codes, code) end end
table.sort(codes)
mms.routeCode = codes[1]
device = function(dt) mms:updateRoute(dt) end
'''

PCM_CAB = r'''
local mod = UBahnSimBerlin_Gesamt
pcm = moduleOf(train, 1)
for name, value in pairs({ activeCode = 899, dir = "A", state = "prepared", index = 1, routeEnded = false, ksSpeakerOn = true, routeAutoMode = true,
  _annQueue = {}, departureTimer = 0, departureArmed = false, _doorCycleOpen = false }) do pcm[name] = value end
-- power, lights and the handover at the terminus: not what this is about
for _, name in ipairs({ "_updateSteuerstromPower", "_adoptTurnaroundRoute", "_adoptAITrainSetup", "_updateAnnouncementAudio", "_updatePcmLights", "_updateFSVolume",
  "_clearTurnaroundRouteTransfer", "_publishTurnaroundRouteTransfer", "_requestAllPassengersLeave" }) do pcm[name] = function() end end
pcm._doorsUnlockedInTrain = function() return doorsReleased end
pcm._allDoorsClosed = function() return not doorsReleased end
device = function(dt) pcm:_updateRuntime(dt) end
'''

MMS_CAB = r'''
mms = moduleOf(train, 1)
local line, routeNo
for l, routes in pairs(UBahnSimBerlin_Gesamt.MMS.ROUTES) do for n, r in pairs(routes) do
  if #(r.stations or {}) > 3 and r.startAnns ~= nil and (line == nil or l < line or l == line and n < routeNo) then line, routeNo = l, n end end end
for name, value in pairs({ line = line, routeNo = routeNo, dir = "A", stationIndex = 1, bhfIndex = 1, _usbZPSuccessSerial = 0, sounds = {} }) do mms[name] = value end
'''

fails = []


def check(cond, text):
    print(("PASS " if cond else "FAIL ") + text, flush=True)
    if not cond:
        fails.append(text)


def decompiled(text):
    """Values the decompiler lost ("return nil, , ") are nil."""
    text = re.sub(r"^(\s*return nil,[ ,]*)$", lambda m: "return nil" + ", nil" * m.group(1).count(","), text, flags=re.M)
    return re.sub(r",\s*,", ", nil,", text)


def game_source(path):
    """The game's Lua, decompiled."""
    with open(path, encoding="utf-8") as f:
        return decompiled(f.read())


class Game:
    def __init__(self, real, *mods, data=DATA, gesamt=True, unknown=False, kind="speakers", driver=False, before=""):
        self.lua = lj.LuaRuntime(unpack_returned_tuples=True)
        self.g = self.lua.globals()
        self.lua.execute(BASE)
        if real:
            for path in (os.path.join(CORE, "SubwaySim2_Core/Content/Lua/RailVehicle/Announcements/AnnouncementData.lua"),
                         os.path.join(CORE, "SubwaySim2_Core/Content/Lua/RailVehicle/Announcements/AnnouncementSpeakers.lua"),
                         os.path.join(GAME_LUA, "RailVehicle/Components/PIS.lua")):
                self.lua.execute(game_source(path))
            self.lua.execute(REAL_PIS)
        else:
            self.lua.execute(MODEL)
        self.lua.execute(data)
        for mod in mods:
            self.lua.execute(mod)
        self.lua.execute(before)
        for name in ("MP_Vehicle.lua", "MP_Use.lua", "MP_Announcements.lua"):
            with open(os.path.join(LUA_DIR, name), encoding="utf-8") as f:
                self.lua.execute(f.read())
        load_patches(self.lua)
        if gesamt:      # loaded after this mod
            self.lua.execute(GESAMT)
            if real and os.path.isdir(os.path.join(EXTERN, "UBahnSimBerlin_Gesamt")):
                self.real_gesamt()
            self.lua.execute(GESAMT_REST)
        if unknown:
            self.lua.execute(UNKNOWN)
        self.lua.execute(TRAIN)
        self.lua.execute(f"{'driver' if driver else 'listener'}Game('{kind}')")

    def real_gesamt(self):
        """The Gesamt mod's own playing and route data instead of the model's."""
        root = os.path.join(EXTERN, "UBahnSimBerlin_Gesamt/Lua/DataTables/Vehicles")
        self.lua.execute('''local m = UBahnSimBerlin_Gesamt
          m.PCM8000_Routes, m.PCM8000_Audio, m.PCM8000, m.MMS = nil, nil, Class("PCM8000"), Class("MMS")
          m.AnalogInputDevice = {}
          m.MMS.ANN_BASE_97 = "/UBahnSimBerlin_Gesamt/Audio/Ansagen/H/Außen/H97/"
          m.MMS.ANN_BASE_01 = "/UBahnSimBerlin_Gesamt/Audio/Ansagen/H/Außen/H01/"
          m.MMS.ANN_BASE_INSIDE = "/UBahnSimBerlin_Gesamt/Audio/Ansagen/H/Innen/"
          m.MMS.ANN_BASE_CAB = "/UBahnSimBerlin_Gesamt/Audio/Ansagen/H/Führerstand/"
          m.MMS.getVehicleNumber = function() return "5030" end
          m.MMS.findVehicleComponent = function(vehicle, name) return Actor.getSceneComponent(vehicle.vehicleBody, name) end
          function m.MMS:_getTrainComposition() return self.vehicle:getTrainComposition() end
          function m.MMS:_areAnyPassengerDoorsUnlocked() return false end
          function m.load(source) local f = assert(loadstring(source)); setfenv(f, m); f() end''')
        for name in ("Shared/PCM8000_Routes.lua", "Shared/PCM8000_Audio.lua", "H97_01/MMS_Routes.lua", "H97_01/MMS_Announcements.lua"):
            with open(os.path.join(root, name), encoding="utf-8") as f:
                self.g.UBahnSimBerlin_Gesamt.load(f.read())

    def ex(self, code):
        self.lua.execute(code)

    def ev(self, code):
        return self.lua.eval(code)

    def heard(self):
        """[(car, component, paths)] since the last time."""
        out = sorted(tuple(h.split(" ", 2)[0].split(":") + [h.split(" ", 1)[1]]) for h in self.g.heard.values())
        self.ex("heard = {}")
        return out

    def logs(self):
        return list(self.g.logs.values())


def pair(real, driver_mods=(), listener_mods=(), kind="speakers"):
    return Game(real, *driver_mods, kind=kind, driver=True), Game(real, *listener_mods, kind=kind)


def events(d):
    """What the driver's game sends now."""
    d.g.clock += 0.1
    out = []
    for m in d.g.report().values():
        msg = P.roundtrip(P.Msg.PLAYER_VEHICLE, {"trainId": 7, "level": 3, "entries": [dict(e) for e in m.entries.values()]}, reliable=True)
        out += msg["entries"]
    return out


def deliver(l, entries):
    msg = P.roundtrip(P.Msg.TRAIN_VEHICLE, {"trainId": 7, "level": 3, "entries": entries}, reliable=True)
    t = l.lua.table_from
    l.g.MP_Vehicle.receive(l.g.world, t({"trainId": 7, "level": 3, "entries": t([t(e) for e in msg["entries"]])}), 9)
    l.g.MP_Vehicle.applyAll(l.g.MP_Vehicle)


def across(d, l, code):
    """The driver's train announces: (what the driver hears, what the listener hears, events)."""
    for game in (d, l):
        game.ex("finishAll()")
    d.ex(code)
    sent = events(d)
    deliver(l, sent)
    return d.heard(), l.heard(), sent


ZP = "announce('fb7Routes', function(d) return d.zpAnn end, { 'outside' })"
KBO = "announce('fb7Routes', function(d) return d.routes[1710].stations[2].A end, { 'inside' }, 1)"
ET = "announce('fb7Routes', function(d) return d.routes[1710].etAnn.B end, { 'outside' })"


def on_all(component, *paths):
    return [(f"car{n}", component, " ".join(paths)) for n in (1, 2, 3)]


def speakers(real):
    print("== speakers of the train: sent, played, the puppet's own silent")
    d, l = pair(real)
    a, b, sent = across(d, l, ZP)
    check(a == b == on_all("PIS_Audio_Ext", "/Base/Ann/DoNotEnter.DoNotEnter"), f"outside, on every car ({b})")
    check([(e["key"], e["car"], e["num"], e["text"]) for e in sent] == [("say", 1, 1, "outside|fb7Routes|0|||g|zpAnn")], f"what is announced is sent, no path ({sent})")
    a, b, sent = across(d, l, KBO)
    check(a == b == on_all("PIS_Audio_Int", "/Base/Gong.Gong", "/Base/Ann/St_Kbo.St_Kbo", "/Base/Ann/ExitRight.ExitRight"), f"the next station inside, with the exit side ({b})")
    check(sent[0]["text"] == "inside|fb7Routes|0||R|s|1710|Kbo|1|A", sent[0]["text"])
    a, b, _ = across(d, l, "announce('fb7Routes', function(d) return d.routes[1710].cabAnn.B end, { 'cab' })")
    check(a == b == [("car1", "PIS_Audio_Cab", "/Base/Ann/Dest_WA.Dest_WA")], f"in the cab only: the same physical car ({b})")

    l.ex("finishAll()")
    l.ex(ZP)
    check(l.heard() == [] and l.ev("AnnouncementSpeakers.playOnTrain(train, 'inside', { '/x' }, 0)") is True, "the puppet's own: silent, but \"played\"")
    if real:
        l.ex("local v = train.vehicles[3]; AnnouncementData.playOnAITrainDelayed(1, v.cabs[1], v, AnnouncementData.get('fb7Routes'), { 'DoNotEnter' }, { 'outside' }); runDelayed()")
        check(l.heard() == [], "also what the AI announces after a delay")
    l.ex("AnnouncementSpeakers.playOnTrain(train, 'inside', { '/Scenario/Msg.Msg' }, 0, nil, nil, EAnnouncementPriority.Background)")
    check(l.heard() == on_all("PIS_Audio_Int", "/Scenario/Msg.Msg"), "messages to the player here still play on another player's train")
    _, b, sent = across(d, l, "AnnouncementSpeakers.playOnTrain(train, 'inside', { '/Scenario/Msg.Msg' }, 0, nil, nil, EAnnouncementPriority.Background)")
    check(sent == [] and b == [], "the driver's own ones are not sent")

    print("== one after the other")
    for game in (d, l):
        game.ex("finishAll()")
    d.ex("started = 0; " + ZP + ZP.replace("zpAnn", "endAnn"))
    first = events(d)
    check(len(first) == 1, "the second waits: not sent yet")
    d.ex("advance(5)")
    second = events(d)
    check([e["text"].split("|")[-1] for e in first + second] == ["zpAnn", "endAnn"], "sent when it begins to sound")
    deliver(l, first)
    deliver(l, second)
    l.ex("advance(5)")
    check([p for _, _, p in l.heard()] == ["/Base/Ann/DoNotEnter.DoNotEnter", "/Base/Ann/Termination.Termination"] * 3, "heard one after the other")

    print("== Hamburg")
    a, b, sent = across(d, l, '''local data = AnnouncementData.get("hhaIbisRoutes")
      list = AnnouncementData.resolve(data, data.manualAnnouncements.Terminus.parts, "inside", nil)
      AnnouncementData.resolve(data, data.zpAnn, "inside", nil)
      AnnouncementSpeakers.playOnTrain(train, "inside", TableUtil.shallowCopy(list), 0.1, function() end, nil, false, nil)''')
    check(a == b == on_all("PIS_Audio_Int", "/HH/END-SON-1.END-SON-1") and sent[0]["text"].endswith("|m|Terminus"), f"a button's announcement, played from a copy ({sent})")
    a, b, sent = across(d, l, "announce('hhaIbisRoutes', function(d) return d.lines.U3.branches[1][3].A end, { 'inside' }, -1)")
    check(a == b == on_all("PIS_Audio_Int", "/HH/SL-again.SL-again") and sent[0]["text"].endswith("|b|U3|1|SL|2|A"), "a station the line passes twice")
    a, b, sent = across(d, l, "announce('hhaIbisRoutes', function(d) return d.lines.U3.branches[1][1].terminusB end, { 'inside' }, -1)")
    check(a == b != [], "the terminus")
    custom = '''local data = AnnouncementData.get("hhaIbisRoutes")
      local paths = AnnouncementData.resolve(data, data.lines.U3.branches[1][2].A, "inside", 1)
      paths[1] = "%s"
      AnnouncementSpeakers.playOnTrain(train, "inside", paths, 0.1)'''
    a, b, sent = across(d, l, custom % "/HH/BA-SON-KE.BA-SON-KE")
    check(a == b == on_all("PIS_Audio_Int", "/HH/BA-SON-KE.BA-SON-KE", "/HH/R.R"), f"a stop that changes its announcement ({b})")
    a, b, sent = across(d, l, custom % "/Unknown/X.X")
    check(b == on_all("PIS_Audio_Int", "/HH/BA.BA", "/HH/R.R"), f"  with a clip this game doesn't know: the stop's usual one ({b})")

    print("== not a puppet of another player: announces by itself")
    l.ex("finishAll(); world.driverId = nil")
    l.ex(ZP)
    check(l.heard() == on_all("PIS_Audio_Ext", "/Base/Ann/DoNotEnter.DoNotEnter"), "an AI train, also one handed back")
    l.ex("world.driverId = 9; finishAll()")
    l.ex(ZP)
    check(len(l.heard()) == 3, "the own train")
    d.ex("finishAll(); for _, v in ipairs(train.vehicles) do v.isAI = true end; MP_Takeover.driving.mode = 'ai'")
    d.ex(ZP)
    check(len(events(d)) == 1 and len(d.heard()) == 3, "the driver's local AI: heard and sent")
    d.ex("finishAll(); saved = MP_Takeover.driving; MP_Takeover.driving = nil")
    d.ex(ZP)
    d.ex("MP_Takeover.driving = saved")
    check(events(d) == [] and len(d.heard()) == 3, "after handing back nothing is sent")


def mods(real):
    print("== announcement mods")
    zp = "/Base/Ann/DoNotEnter.DoNotEnter"
    kbo = ("/Base/Gong.Gong", "/Base/Ann/St_Kbo.St_Kbo", "/Base/Ann/ExitRight.ExitRight")
    both = VOICES % VOICES_2

    d, l = pair(real, [both], [])
    d.ex("chooseSet('fb7Routes', 1)")
    a, b, sent = across(d, l, ZP)
    check(a == on_all("PIS_Audio_Ext", "/Voices/P/Out/Zurück.Zurück") and b == on_all("PIS_Audio_Ext", zp), f"only the driver has it: the game's own ({b})")
    check(sent[0]["text"] == "outside|fb7Routes|1|mods.Voices||g|zpAnn", sent[0]["text"])
    check(across(d, l, KBO)[1] == on_all("PIS_Audio_Int", *kbo), "  the station of a route the mod replaced")
    check(across(d, l, ET)[1] == on_all("PIS_Audio_Ext", "/Base/Ann/Dest_WA.Dest_WA"), "  the direction")
    not_out = "announce('fb7Routes', function(d) return d.notOutAnn end, { 'inside' })"
    a, b, _ = across(d, l, not_out)
    check(len(a) == 3 and b == [] and len(l.logs()) == 1, f"  one the game doesn't have: silent, one line in the log ({l.logs()})")
    for _ in range(5):
        across(d, l, not_out)
    check(l.logs() == [], "  and no more lines for it")

    d, l = pair(real, [], [both])
    l.ex("chooseSet('fb7Routes', 1)")
    a, b, _ = across(d, l, ZP)
    check(a == b == on_all("PIS_Audio_Ext", zp), "only the listener has it: the game's own, as the driver")

    d, l = pair(real, [both], [both])
    d.ex("chooseSet('fb7Routes', 1)")
    l.ex("chooseSet('fb7Routes', 2)")
    a, b, _ = across(d, l, ZP)
    check(a == b == on_all("PIS_Audio_Ext", "/Voices/P/Out/Zurück.Zurück"), "both, another set chosen: the driver's")
    check(across(d, l, KBO)[1] == on_all("PIS_Audio_Int", "/Voices/P/In/Kbo.Kbo"), "  the mod's station")
    check(l.ev("AnnouncementData.get('fb7Routes').activeSetId") == 2, "  the listener's own choice stays")
    d.ex("chooseSet('fb7Routes', 0)")
    a, b, _ = across(d, l, ZP)
    check(a == b == on_all("PIS_Audio_Ext", zp), "  the driver goes back to the standard: so does the listener's game")

    print("== versions")
    d, l = pair(real, [both], [VOICES % ""])
    d.ex("chooseSet('fb7Routes', 2)")
    a, b, _ = across(d, l, ZP)
    check(a == on_all("PIS_Audio_Ext", "/Voices/H/Out/Zurück.Zurück") and b == on_all("PIS_Audio_Ext", zp), "the listener's older mod lacks the set: the game's own")
    d, l = pair(real, [VOICES_NEW % ""], [VOICES % ""])
    d.ex("chooseSet('fb7Routes', 1)")
    a, b, _ = across(d, l, "announce('fb7Routes', function(d) return d.routes[9999].etAnn.A end, { 'outside' })")
    check(len(a) == 3 and b == [] and len(l.logs()) == 1, "a route it lacks: silent, one line")
    d, l = pair(real, [VOICES % ""], [VOICES % ""])
    d.ex("chooseSet('fb7Routes', 1)")
    l.ex("missing['/Voices/P/Out/Zurück.Zurück'] = true")
    across(d, l, ZP)
    l.ex("advance(5); heard = {}")
    deliver(l, [{"car": 1, "key": "say", "num": 1, "text": "outside|fb7Routes|0|||g|endAnn"}])
    check(len(l.heard()) == 3, "a clip its files lack: silent, the next one plays")

    d, l = pair(real, [both], [OTHER_MOD])
    d.ex("chooseSet('fb7Routes', 1)")
    check(across(d, l, ZP)[1] == on_all("PIS_Audio_Ext", zp), "a set with the same number from another mod: the game's own")


def pis(real):
    print("== PIS")
    d, l = pair(real, kind="pis")
    say = '''local v = byNumber(train, 2)
      announcement = { audioPaths = { %s }, skipBell = true }
      v.components[PIS]:enqueueAnnouncement(announcement%s)'''
    paths = '"/Car/Bell.Bell", "/Car/Next.Next", "/HH/AL/FA.FA", "/HH/AL/U1.U1"'
    a, b, sent = across(d, l, say % (paths, ""))
    check(a == b == [("car2", "PIS_Audio", "/Car/Bell.Bell /Car/Next.Next /HH/AL/FA.FA /HH/AL/U1.U1")] and sent[0]["key"] == "ann", f"the lists of the PIS and the stations: on the same car ({b})")
    a, b, sent = across(d, l, '''local data = AnnouncementData.get("hhaIbisRoutes")
      local paths = AnnouncementData.resolve(data, data.lines.U3.branches[1][2].A, "inside", -1)
      if not AnnouncementSpeakers.playOnTrain(train, "inside", paths, 0.1) then byNumber(train, 1).components[PIS]:enqueueAnnouncement({ audioPaths = paths, skipBell = true }) end''')
    check(a == b == [("car1", "PIS_Audio", "/HH/BA.BA /HH/L.L")] and [e["key"] for e in sent] == ["say"], f"a train without the speakers: once, on the PIS ({b}, {sent})")

    l.ex("finishAll()")
    l.ex(say % (paths, ""))
    check(l.heard() == [], "the puppet's own: silent")
    l.ex("world.driverId = nil")
    l.ex(say % (paths, ""))
    check(len(l.heard()) == 1, "handed back: heard")
    l.ex("world.driverId = 5")

    for text, code in (("a clip this game doesn't know", say % ('"/Car/Bell.Bell", "/Evil/X.X"', "")), ("a path of something else", say % ('"/Game/Map.Map"', ""))):
        a, b, sent = across(d, l, code)
        check(len(a) == 1 and len(sent) == 1 and b == [] and len(l.logs()) == 1, f"{text}: silent, one line")
    a, b, sent = across(d, l, say % ('"Shared/Sounds/MicRecording"', ""))
    check(len(a) == 1 and sent == [], "microphone recordings are not sent")
    a, b, sent = across(d, l, say % (", ".join(f'"/Long/{"x" * 80}{i}.X"' for i in range(20)), ""))
    check(len(a) == 1 and sent == [], "too long: not cut, not sent")
    a, b, sent = across(d, l, (say % (paths, "")) + "; byNumber(train, 2).components[PIS].abortedAnnouncement = announcement; byNumber(train, 2).components[PIS]:enqueueAnnouncement(announcement, true)")
    check(len(sent) == 1, "going on after a message to the driver: not sent again")
    d.ex("byNumber(train, 2).components[PIS].abortedAnnouncement = nil")
    a, b, sent = across(d, l, (say % (paths, "")) + "; local p = byNumber(train, 2).components[PIS]; second = { audioPaths = { '/Car/Next.Next' }, skipBell = true }; p:enqueueAnnouncement(second); p:enqueueAnnouncement(second)")
    check(len(sent) == 2, f"one that already waits is not sent twice ({len(sent)})")


def snd(*events):
    return [(e["key"], e["num"], e["text"].split("\n")[0], e["text"].split("\n")[1].split("/")[-1]) for e in events]


def devices(real):
    print("== a device of a mod nobody has heard of")
    clip = "/SomeVehicleMod/Sounds/Hallo.Hallo"
    both = lambda **kw: (Game(real, unknown=True, gesamt=False, driver=True, **kw), Game(real, unknown=True, gesamt=False, **kw))
    d, l = both()
    value = lambda game, car, name: game.ev(f"params['car{car}:Dach-Lautsprecher_Süd.{name}']")
    a, b, sent = across(d, l, f"player:play({{ '{clip}', '/SomeVehicleMod/Sounds/Du.Du' }}, {{ Loudness = 0.7, Voice = 3, Echo = true }})")
    check(a == b == on_all("Dach-Lautsprecher_Süd", clip, "/SomeVehicleMod/Sounds/Du.Du"), f"heard on the same component of every car ({b})")
    check(len(sent) == 1 and (sent[0]["key"], sent[0]["num"]) == ("snd", 7), f"one event for all cars ({sent})")
    check([(value(l, n, "Loudness"), value(l, n, "Voice"), value(l, n, "Echo")) for n in (1, 2, 3)] == [(0.7, 3, True)] * 3, "with its settings")
    a, b, sent = across(d, l, f"player:play({{ '{clip}' }}, {{}}, 3)")
    check(a == b == [("car3", "Dach-Lautsprecher_Süd", clip)] and sent[0]["car"] == 3 and sent[0]["num"] == 4, f"on one car: the same physical one ({b})")

    print("== while it plays, and its end")
    across(d, l, f"player:play({{ '{clip}', '{clip}', '{clip}' }}, {{ Loudness = 0.5 }})")
    d.ex("for _, v in ipairs(train.vehicles) do player:loudness(v, 0.2) end; advance(0.3)")
    change = events(d)
    deliver(l, change)
    check([(e["key"], e["num"]) for e in change] == [("snp", 7)] and value(l, 2, "Loudness") == 0.2, f"louder or quieter: one event ({change})")
    d.ex("for i = 1, 5 do advance(0.3) end")
    check(events(d) == [], "nothing changes: nothing is sent")
    l.ex("heard, stops = {}, {}; player:play({ '/SomeVehicleMod/Sounds/Own.Own' }, { Loudness = 9 }); for _, v in ipairs(train.vehicles) do player:stop(v) end")
    check(l.heard() == [] and l.ev("next(stops)") is None and l.ev("active['car1:Dach-Lautsprecher_Süd']") is True and value(l, 1, "Loudness") == 0.2,
          "the puppet's own device meanwhile: silent, and it can't stop the driver's or change it")
    d.ex("for _, v in ipairs(train.vehicles) do player:stop(v) end; advance(0.3)")
    stop = events(d)
    check([(e["key"], e["num"]) for e in stop] == [("snx", 7)] and l.ev("active['car1:Dach-Lautsprecher_Süd']") is True, f"stopped by the driver ({stop})")
    deliver(l, stop)
    check(l.ev("active['car1:Dach-Lautsprecher_Süd']") is False, "  stops here too")
    _, _, sent = across(d, l, f"player:play({{ '{clip}' }}, {{}})")
    d.ex("advance(0.8); for _, v in ipairs(train.vehicles) do player:stop(v) end; advance(0.3)")
    check(events(d) == [], "its usual end isn't sent")
    l.ex("advance(5)")
    check(l.ev("active['car1:Dach-Lautsprecher_Süd']") is False, "  it ends here by itself")
    across(d, l, f"player:play({{ '{clip}' }}, {{}})")
    l.ex("world.driverId = nil; heard = {}; player:play({ '/SomeVehicleMod/Sounds/Own.Own' }, {}); for i = 1, 3 do clock = clock + 5; MP_Announcements.update() end")
    check(len(l.heard()) == 3 and l.ev("active['car1:Dach-Lautsprecher_Süd']") is True, "handed back: the train's own is heard, and nobody stops it")
    l.ex("world.driverId = 5")

    print("== what a listener doesn't play")
    a, b, sent = across(d, l, "player:play({ '/Shared/Sounds/MicRecording' }, {})")
    check(len(a) == 3 and sent == [], "microphone recordings are not sent")
    fits = {"car": 1, "key": "snd", "num": 7}
    for text, name, path in (("a mod that isn't installed", "Dach-Lautsprecher_Süd", "/OtherMod/A.A"), ("the engine's or the game's other files", "Dach-Lautsprecher_Süd", "/Game/Maps/Berlin.Berlin"),
                             ("no mod, but a table of Lua", "Dach-Lautsprecher_Süd", "/string/A.A"), ("the globals", "Dach-Lautsprecher_Süd", "/_G/A.A"),
                             ("out of the mod's folder", "Dach-Lautsprecher_Süd", "/SomeVehicleMod/../Game/A.A"), ("no clip", "Dach-Lautsprecher_Süd", ""),
                             ("one of two clips", "Dach-Lautsprecher_Süd", clip + "|/Game/X.X"), ("a component the car lacks", "Nothing", clip), ("a component that isn't a sound", "Cab_Mesh", clip)):
        l.ex("finishAll()")
        deliver(l, [dict(fits, text=f"{name}\n{path}\nfLoudness=1")])
        check(l.heard() == [] and len(l.logs()) == 1 and l.ev("world.announcementWarned") is None, f"{text}: silent, one line")
    l.ex("finishAll()")
    deliver(l, [dict(fits, text="Dach-Lautsprecher_Süd\n/Base/Ann/DoNotEnter.DoNotEnter\n")])
    check(len(l.heard()) == 3, "a clip of the game's own announcements: played")
    deliver(l, [dict(fits, text=f"Dach-Lautsprecher_Süd\n{clip}\nfLoudness=1e30|fnan=nan|fBad\"=1|xLoudness=1|iVoice=-900|fX=")])
    check(value(l, 1, "Loudness") == 24 and value(l, 1, "Voice") == -24 and value(l, 1, "nan") is None, "settings are limited")
    l.ex("finishAll(); stops = {}")
    deliver(l, [dict(fits, key="snx", text="PIS_Audio_Int"), dict(fits, key="snp", text="PIS_Audio_Int\nfSpeakerVolume=0")])
    check(l.ev("stops['car1:PIS_Audio_Int']") is None and l.ev("params['car1:PIS_Audio_Int.SpeakerVolume']") != 0, "only what the driver's device plays is stopped or changed")

    print("== mods that use the game's PIS with files of their own")
    d, l = both(kind="pis")
    own = f"byNumber(train, 2).components[PIS]:enqueueAnnouncement({{ audioPaths = {{ '{clip}' }}, skipBell = true }})"
    a, b, _ = across(d, l, own)
    check(a == b == [("car2", "PIS_Audio", clip)], f"a vehicle's or a map's own announcement ({b})")
    l = Game(real, kind="pis")
    check(across(d, l, own)[1] == [] and len(l.logs()) == 1, "  without the mod: silent, one line")

    d, l = Game(real, unknown=True, driver=True), Game(real)
    a, b, _ = across(d, l, f"player:play({{ '{clip}' }}, {{}})")
    check(a != [] and b == [] and len(l.logs()) == 1, "a listener without the mod: silent, one line")
    d, l = both()
    l.ex("world.driverId = nil")
    check(across(d, l, "")[1] == [] and l.ev("(function() player:play({ '/SomeVehicleMod/A.A' }, {}) return #heard end)()") == 3, "an AI train: its device plays")
    game = Game(real, unknown=True, driver=True)
    game.ex("MP_Takeover.driving = nil; player:play({ '/SomeVehicleMod/A.A' }, {}); advance(1)")
    check(len(game.heard()) == 3 and game.ev("MP_Takeover.driving") is None, "a train nobody drives here: nothing is noted")


def gesamt_devices(real):
    out, inside, cab = (f"/UBahnSimBerlin_Gesamt/Audio/Ansagen/F/{x}/" for x in ("Außen", "Innen", "Führerstand"))
    print("== PCM8000 (F74E, F76E)")
    d, l = pair(real, kind="pcm")
    d.ex("byNumber(train, 1).cabs[1].modules[1].volume = 0.9")
    l.ex("byNumber(train, 1).cabs[1].modules[1].volume = 0.3")
    a, b, sent = across(d, l, "pcmPlay3D(moduleOf(train, 1), 'Zurückbleiben_bitte.Zurückbleiben_bitte')")
    zp = "Zurückbleiben_bitte.Zurückbleiben_bitte"
    check(a == b == sorted((f"car{n}", c, p + zp) for n in (1, 2, 3) for c, p in (("PIS_Audio", out), ("PIS_AudioInt", inside), ("PIS_AudioFS", cab))), f"outside, inside, cab loudspeaker ({len(a)}, {len(b)})")
    check(snd(*sent) == [("snd", 7, c, zp) for c in ("PIS_Audio", "PIS_AudioInt", "PIS_AudioFS")], f"one event for each kind of loudspeaker ({snd(*sent)})")
    check(l.ev("params['car2:PIS_AudioFS.KontrLsp']") == 0.9, "the cab loudspeaker as loud as the driver has it")
    a, b, sent = across(d, l, "moduleOf(train, 1)._kontrPitch = 12.5; pcmPlayFS(moduleOf(train, 1), 'Bo.Bo')")
    check(a == b == [(f"car{n}", "PIS_AudioFS", cab + "Bo.Bo") for n in (1, 2, 3)] and l.ev("params['car1:PIS_AudioFS.KontrPitch']") == 12.5, "spooling: cab loudspeaker only, its pitch")
    d.ex("moduleOf(train, 1)._kontrPitch = 0")
    l.ex("finishAll(); sounds2D = 0; pcmPlay3D(moduleOf(train, 1), 'Bo.Bo')")
    check(l.heard() == [] and l.g.sounds2D == 0, "the puppet's own: silent, also not in 2D")
    l.ex("world.driverId = nil; pcmPlay3D(moduleOf(train, 1), 'Bo.Bo')")
    check(len(l.heard()) == 9, "handed back: heard")

    print("== MMS (H97, H01)")
    d, l = pair(real, kind="mms")
    a, b, sent = across(d, l, "moduleOf(train, 1):_playAnnouncementAllChannels({ A = '/UBahnSimBerlin_Gesamt/Audio/Ansagen/H/Außen/H97/Bo.Bo' })")
    check(a == b and len(a) >= 6 and len(sent) == len(a) / 3 and {e["num"] for e in sent} == {7}, f"every track of every car ({len(a)}, {len(b)}, {snd(*sent)})")
    check(l.ev("params['car2:PIS_Audio_In.PlayGain']") == d.ev("params['car2:PIS_Audio_In.PlayGain']") == 0.8, "how loud a track is, set before its clip")
    l.ex("finishAll()")
    check(l.ev("moduleOf(train, 1):_playAnnouncementAllChannels('Bo.Bo')")[0] is True and l.heard() == [], "the puppet's own: silent")
    l.ex("world.driverId = nil; moduleOf(train, 1):_playAnnouncementAllChannels('Bo.Bo')")
    check(len(l.heard()) == len(a), "handed back: heard")
    if real:
        across(d, Game(real, kind="mms"), "moduleOf(train, 1):_playAnnouncementAllChannels('Bo.Bo')")
        l = Game(real, kind="mms")
        across(d, l, "moduleOf(train, 1):_playAnnouncementAllChannels('Bo.Bo')")
        d.ex("moduleOf(train, 1)._areAnyPassengerDoorsUnlocked = function() return true end; moduleOf(train, 1):_updateAnnouncementPlayGains(0.2); advance(0.3)")
        deliver(l, events(d))
        check([l.ev(f"params['car3:{c}.PlayGain']") for c in ("PIS_Audio_In", "PIS_Audio_Out")] == [0, 0.475], "the doors are released meanwhile: it goes on outside, as at the driver's")
        # an AI train announces when a player takes it over: its device goes on for a while
        d, l = pair(real, kind="mms")
        l.ex("""released = true; device = moduleOf(train, 1); device._areAnyPassengerDoorsUnlocked = function() return released end
          world.driverId = nil; device:_playAnnouncementAllChannels('Bo.Bo'); world.driverId = 5""")
        d.ex("moduleOf(train, 1)._areAnyPassengerDoorsUnlocked = function() return true end; moduleOf(train, 1):_playAnnouncementAllChannels('L.L')")
        deliver(l, events(d))
        running = l.ev("next(device._announcementAudioPlaying) ~= nil")
        l.ex("released = false; device:_updateAnnouncementPlayGains(0.2)")
        check(running and [l.ev(f"params['car1:{c}.PlayGain']") for c in ("PIS_Audio_In", "PIS_Audio_Out")] == [0, 0.475],
              "taken over while the train announced by itself: that device leaves the volume of the driver's alone")

    d, l = Game(real, kind="mms", driver=True), Game(real, kind="speakers", gesamt=False)
    a, b, sent = across(d, l, "moduleOf(train, 1):_playAnnouncementAllChannels('Bo.Bo')")
    check(a != [] and b == [] and len(l.logs()) == len(sent), "a listener without the Gesamt mod: silent, one line for each")

    print("== another version of the game, whose own players work in another way")
    game = Game(real, unknown=True, driver=True, before="AnnouncementSpeakers._playNext = nil")
    game.ex("player:play({ '/SomeVehicleMod/A.A' }, {})")
    check(len(game.heard()) == 3 and events(game) == [] and len(game.logs()) == 1, "devices play, but aren't shared; one line")


REAL_ONES = [("say", "outside|fb7Routes|0|||g|zpAnn"), ("say", "inside|fb7Routes|1|mods.Voices|R|s|1710|Kbo|1|A"), ("say", "outside|fb7Routes|2|mods.Voices||r|1710|etAnn|B"),
             ("say", "inside|hhaIbisRoutes|0||L|b|U3|1|BA|1|A"), ("say", "inside|hhaIbisRoutes|0|||m|Terminus"), ("say", "inside|hhaIbisRoutes|0|||m|Terminus\n/HH/BA.BA|/HH/L.L"),
             ("ann", "/Car/Bell.Bell|/HH/AL/FA.FA"),
             ("snd", "PIS_Audio\n/UBahnSimBerlin_Gesamt/A/Bo.Bo\nfKontrLsp=0.5"), ("snd", "Dach-Lautsprecher_Süd\n/UBahnSimBerlin_Gesamt/A/Bo.Bo|/Base/Ann/DoNotEnter.DoNotEnter\niVoice=1"),
             ("snp", "PIS_Audio\nfKontrLsp=0.5"), ("snx", "PIS_Audio")]


def hostile(real):
    print("== anything another player could send")
    d, l = pair(real, [], [VOICES % VOICES_2])
    played = set()
    for kind in ("speakers", "pis", "pcm", "mms"):
        l.ex(f"listenerGame('{kind}'); finishAll(); MP_Announcements.logged = nil")
        words = ["outside", "inside", "cab", "fb7Routes", "ibisRoutes", "hhaIbisRoutes", "routes", "0", "1", "2", "-1", "1e400", "nan", "mods.Voices", "", "L", "R", "g", "r", "s", "b",
                 "m", "zpAnn", "etAnn", "exitRight", "routes", "announcementSets", "variantOf", "__index", "1710", "Kbo", "A", "B", "key", "line", "stations", "U3", "SL", "%s%d", "\n", "\t",
                 "/Evil/X.X", "/Base/Ann/DoNotEnter.DoNotEnter", "Bo.Bo", "Terminus", "x" * 300, "Cab_Mesh", "PIS_Audio_Int", "/UBahnSimBerlin_Gesamt/../X.X", "/string/X.X", "fDelay=1e9", "fDelay=-1e9"]
        rnd = random.Random(kind)
        for i in range(4000):
            n = rnd.randint(0, 11)
            text = "|".join(rnd.choice(words) for _ in range(n))
            if rnd.random() < 0.5:
                text = "|".join(["inside", rnd.choice(words[3:6]), rnd.choice(["0", "1"]), rnd.choice(["", "mods.Voices"]), "R"]) + "|" + text
            key = None
            if rnd.random() < 0.4:      # nearly right: one field of a real one replaced
                key, text = rnd.choice(REAL_ONES)
                fields = re.split(r"([|\n])", text)
                if rnd.random() < 0.7:
                    fields[rnd.randrange(0, len(fields), 2)] = rnd.choice(words)
                text = "".join(fields)
            e = {"car": rnd.choice([0, 1, 2, 3, 4, 255]), "key": key or rnd.choice(["say", "ann", "snd", "snp", "snx", "play", "", "__index"]),
                 "num": rnd.choice([0, 1, 3, 7, -5, 2000000, 0.5]), "text": text[:1000]}
            deliver(l, [e])
            if i % 5 == 0:
                l.ex("local h, g = heard, logs; finishAll(); heard, logs = h, g")
        played |= {p for _, _, ps in l.heard() for p in ps.split(" ")}
        check(l.ev("world.announcementWarned") is None, f"{kind}: no error ({[x for x in l.logs() if 'cannot' in x]})")
        check(len(l.logs()) <= l.ev("MP_Announcements.LOG_MAX"), f"{kind}: at most {l.ev('MP_Announcements.LOG_MAX')} lines in the log ({len(l.logs())})")
    own = r"/Base/(Gong|Ann/(DoNotEnter|Termination|Dest_\w+|St_\w+|ExitRight))\.|/Voices/[PH]/(In|Out)/(Zurück|StayIn|U1_\w+|WA|WA_End|Kbo|ExitRight|Termination|Gong|Dest_\w+|St_\w+)\.|/HH/|/Car/(Bell|Next)\.|/UBahnSimBerlin_Gesamt/A/Bo\.Bo$"
    foreign = sorted(p for p in played if not re.match(own, p) or "Evil" in p)
    check(len(played) > 15 and not foreign, f"only this game's own clips were played ({len(played)} different, foreign: {foreign[:5]})")
    l.ex("finishAll(); listenerGame('speakers')")
    l.g.MP_Vehicle.receive(l.g.world, l.lua.eval("(function() local e = {} for i = 1, 200 do e[i] = { car = 1, key = 'say', num = 1, text = 'x' } end return { level = 3, entries = e } end)()"), 9)
    check(l.ev("#world.vehicleEvents") == l.ev("MP_Vehicle.EVENT_QUEUE"), "a flood of them: only some wait")


def script(game, path, *functions, module=None):
    """Loads a script of a train: all of it, or only some of its functions."""
    with open(path, encoding="utf-8") as f:
        text = f.read()
    if functions:
        found = [re.search(rf"^(function {re.escape(n)}\(.*?^end;?|{re.escape(n)} = function\(.*?^end)$", text, re.M | re.S) for n in functions]
        missing = [n for n, m in zip(functions, found) if m is None]
        if missing:
            raise SystemExit(f"{path}: the test doesn't find {missing}")
        text = "\n".join(m.group(1) for m in found)
    if module is not None:
        game.g.UBahnSimBerlin_Gesamt.load(module + text)
    else:
        game.ex(decompiled(text))


def journey(d, l, seconds, code=""):
    """Time goes on in both games: (what the driver hears, what the listener hears, places of the events)."""
    a, b, sent = [], [], []
    d.ex(code)
    for _ in range(int(seconds / 0.25)):
        d.ex("ride(0.25)")
        now = events(d)
        deliver(l, now)
        l.ex("ride(0.35)")
        a, b, sent = a + d.heard(), b + l.heard(), sent + now
    return a, b, [e["text"] for e in sent]


def trains():
    print("== the trains' own scripts: by themselves and by the driver's buttons, all from the driver's game")
    berlin = os.path.join(CORE, "SubwaySim_Berlin/Content/Lua/DataTables")
    hamburg = os.path.join(CORE, "SubwaySim_Hamburg/Content/Lua/DataTables")

    def two(city, kind, files, setup, gesamt=False):
        data = f"g_scenario = {{ mapName = '{city}', map = {{ stations = {{}} }} }}\n"
        games = Game(True, data=data, kind=kind, driver=True, gesamt=gesamt), Game(True, data=data, kind=kind, gesamt=gesamt)
        for game in games:
            game.ex(RIDE)
            for f in files:
                script(game, *f) if isinstance(f, tuple) else script(game, f)
            game.ex("prepareRide()")
        games[0].ex(setup)
        return games

    def step(d, l, text, code, seconds, *expected):
        """Each expected: part of the event's text. Heard: the same on both sides."""
        a, b, sent = journey(d, l, seconds, code)
        fits = len(sent) == len(expected) and all(re.search(e, s) for e, s in zip(expected, sent))
        check(fits and a == b and (len(a) > 0) == (len(expected) > 0), f"{text}: {sent or 'nothing'} (heard {len(a)}, {len(b)})")

    print("-- A3L92, A3E, G1E: the ELA")
    d, l = two("Berlin", "speakers", [os.path.join(berlin, "Announcements/Berlin_FB7.lua"), os.path.join(berlin, "Vehicles/A3L92/Berlin_ELA.lua")], ELA_CAB)
    step(d, l, "doors released at a station", "doorsReleased = true", 5)
    step(d, l, "ET, \"Einsteigen bitte\"", "ela:onButtonAnnouncementToBoard()", 20, r"^outside\|.*\|r\|1710\|etAnn\|A$")
    step(d, l, "ZP, \"Zurückbleiben\"", "ela:onButtonAnnouncementStandBack()", 20, r"^outside\|.*\|g\|zpAnn$")
    step(d, l, "departure: the next station, by itself", "doorsReleased = false; speed = 30; lever = 1", 40, r"^inside\|.*\|R\|s\|1710\|S\|1\|A$")
    d.ex("speed, lever = 0, 0; ela.currentIndex = #ela:getStations() - 1; doorsReleased = true")
    journey(d, l, 5)
    step(d, l, "the last station, by itself", "doorsReleased = false; speed = 30; lever = 1", 40, r"^inside\|.*\|s\|1710\|U\|1\|A$")
    step(d, l, "\"Aussteigen\" when the doors are released there, by itself", "speed, lever = 0, 0; doorsReleased = true", 20, r"^outside\|.*\|g\|endAnn$")
    step(d, l, "ZP once more: \"Aussteigen\" again", "ela:onButtonAnnouncementStandBack()", 20, r"^outside\|.*\|g\|endAnn$")

    print("-- HK: the MMS")
    d, l = two("Berlin", "speakers", [os.path.join(berlin, "Announcements/Berlin_IBIS.lua"), os.path.join(berlin, "Vehicles/HK/MMS/Hk_MMS.lua")], HK_CAB)
    code = d.ev("mms.routeCode")
    step(d, l, "doors released: the direction, by itself", "doorsReleased = true", 20, rf"^outside\|.*\|r\|{code}\|doorAnn\|A$")
    step(d, l, "ET, \"Einsteigen bitte\"", "mms:onButtonAnnouncementToBoard()", 10, r"^outside\|.*\|g\|etAnn$")
    step(d, l, "ZP, \"Zurückbleiben\"", "mms:onButtonAnnouncementStandBack()", 10, r"^outside\|.*\|g\|zpAnn$")
    step(d, l, "departure: the next station, by itself", "doorsReleased = false; speed = 30", 40, rf"^inside\|.*\|s\|{code}\|[^|]+\|1\|A$")
    step(d, l, "\"Aussteigen\" at the terminus, by itself", "speed = 0; mms.routeIndex = #mms:getStations(); doorsReleased = true", 20, r"^outside\|.*\|g\|endAnn$")

    print("-- Hamburg: next stop (DT5 by itself, DT4 by its button), also without the speakers, dispatch button")
    functions = [f"MapHamburg.{n}" for n in ("getAnnouncementData", "getAnnouncementStation", "announceStop", "getManualAnnouncements", "playDispatchAnnouncement")]
    files = [os.path.join(hamburg, "Announcements/Hamburg_IBIS.lua"), (os.path.join(hamburg, "Hamburg.lua"), *functions)]
    stop = """local v = byNumber(train, 1)
      timetable = makeTimetable("U3", "BA", "SA", "KE")
      MapHamburg:announceStop(v.components[PIS], timetable, %d, %s)"""
    for kind, vehicle in (("speakers", "DT4, DT5"), ("pis", "a train without the speakers")):
        d, l = two("Hamburg", kind, [], "")
        for game in (d, l):
            game.ex("MapHamburg = {}")
            for f in files:
                script(game, *f) if isinstance(f, tuple) else script(game, f)
        d.ex("finishAll()")
        step(d, l, f"{vehicle}: the next stop", stop % (2, "false"), 10, r"hhaIbisRoutes\|.*\|b\|U3\|\d\|SA\|1\|A$")
        for game in (d, l):
            game.ex("finishAll()")
        step(d, l, f"{vehicle}: the last stop", stop % (3, "true"), 10, r"hhaIbisRoutes\|.*\|b\|U3\|\d\|KE\|1\|(terminus)?A$")
        for game in (d, l):
            game.ex("finishAll()")
        step(d, l, f"{vehicle}: the dispatch button, \"Zurückbleiben\"", "MapHamburg.playDispatchAnnouncement(byNumber(train, 1))", 10, r"zpAnn$|DIS-SON")
        l.ex("finishAll()")
        l.ex(stop % (2, "false"))
        l.ex("for i = 1, 20 do ride(0.5) end")
        check(l.heard() == [], f"{vehicle}: the puppet's own next stop: silent")

    root = os.path.join(EXTERN, "UBahnSimBerlin_Gesamt/Lua/DataTables/Vehicles")
    if not os.path.isdir(root):
        print("SKIPPED: F74E, F76E, H97 (the Gesamt mod)")
        return
    print("-- F74E, F76E: the PCM8000")
    locals_ = """local ROUTES = PCM8000_Routes.ROUTES
      local reversedStations = {}
      local function clampValue(v, lo, hi) return math.max(lo, math.min(hi, v)) end
      """
    d, l = two("Berlin", "pcm", [], "", gesamt=True)
    for game in (d, l):
        with open(os.path.join(root, "Shared/PCM8000.lua"), encoding="utf-8") as f:
            constants = "\n".join(re.findall(r"^PCM8000\.[A-Z_]+\s*=\s*[\d.]+;", f.read(), re.M))
        script(game, os.path.join(root, "Shared/PCM8000.lua"), "PCM8000:onButtonAnnouncementToBoard", "PCM8000:onButtonStandBack", "PCM8000:_updateRuntime",
               "PCM8000:_nextStation", "PCM8000:_playEnd", "PCM8000:_currentStations", "PCM8000.getRouteStations", "PCM8000.resolveAnnouncement",
               "PCM8000:_doorsUnlockedOrGrace", "PCM8000:_updateDoorCycle", module=locals_ + constants + "\n")
    d.ex(PCM_CAB)
    step(d, l, "ET: the direction, first in the cab only", "doorsReleased = true; pcm:onButtonAnnouncementToBoard()", 10, r"/U8_PB\.U8_PB\n")
    step(d, l, "ET again: outside", "pcm:onButtonAnnouncementToBoard()", 10, *[r"/U8_PB\.U8_PB\n"] * 3)
    step(d, l, "ZP, \"Zurückbleiben\"", "pcm:onButtonStandBack()", 10, *[r"/Zurückbleiben"] * 3)
    step(d, l, "departure: the next station, by itself", "doorsReleased = false; speed = 30; lever = 1", 40, *[r"/L\.L\n"] * 2)
    d.ex("pcm.index = #pcm:_currentStations() - 1; pcm.departureArmed = true")
    last = d.ev("pcm:_currentStations()[#pcm:_currentStations()].ann:match('[^/]+$')")
    step(d, l, "the last station, by itself", "", 40, *["/" + re.escape(last)] * 2)
    step(d, l, "\"Aussteigen\" when the doors are released there, by itself", "speed, lever = 0, 0; doorsReleased = true", 10, *[r"/Aussteigen"] * 3)

    print("-- H97, H01: the MMS of the Gesamt mod")
    d, l = two("Berlin", "mms", [], "", gesamt=True)
    for game in (d, l):
        script(game, os.path.join(root, "H97_01/MMS_Route.lua"), "MMS:_getRoute", "MMS:_getCurrentStations", "MMS:_isAtEndStation", "MMS:_getCurrentStation", module="")
    d.ex(MMS_CAB)
    step(d, l, "doors released: the direction, by itself", "mms:_playDirectionOrEndAnnouncement()", 5, *[r"^PIS_Audio_"] * 3)
    step(d, l, "ET, \"Einsteigen bitte\"", "mms:onETPressed(true)", 5, *[r"/Einsteigen"] * 3)
    step(d, l, "ZP, \"Zurückbleiben\"", "mms:onZPPressed(true)", 5, *[r"/Zurückbleiben"] * 3)
    step(d, l, "the next station, by itself", "mms.stationIndex = 2; mms:_playCurrentAnnouncement(false)", 5, *[r"^PIS_Audio_"] * 3)
    step(d, l, "\"Aussteigen\" at the terminus, by itself", "mms.stationIndex = #mms:_getCurrentStations(); mms:_playDirectionOrEndAnnouncement()", 5, *[r"/Aussteigen"] * 3)


def real_data():
    """Every announcement of the game's own data and of the mods installed next to it."""
    print("== every announcement of the real data")
    tables = {"Berlin": ("SubwaySim_Berlin/Content/Lua/DataTables/Announcements/Berlin_FB7.lua", "SubwaySim_Berlin/Content/Lua/DataTables/Announcements/Berlin_IBIS.lua"),
              "Hamburg": ("SubwaySim_Hamburg/Content/Lua/DataTables/Announcements/Hamburg_IBIS.lua",)}
    mod_files = {"Berlin": ("UBahnSimBerlin_BVGAnsagenMod", "Lua/DataTable/*.lua"), "Hamburg": ("Hochbahn_U3Ansagen", "Lua/DataTables/Announcements/*.lua")}
    for city, files in tables.items():
        data = f"g_scenario = {{ mapName = '{city}', map = {{ stations = {{}} }} }}\n"
        name, pattern = mod_files[city]
        found = sorted(glob.glob(os.path.join(EXTERN, name, pattern)))

        def load(game, with_mod):
            for f in files:
                game.ex(game_source(os.path.join(CORE, f)))
            if with_mod:
                game.ex(f"realManager = g_contentManager; g_contentManager = {{ addContent = function(_, t) addMod('{name}', t) end }}")
                for f in found:
                    with open(f, encoding="utf-8") as h:
                        game.ex(h.read())
                game.ex("g_contentManager = realManager")
        with_mod = bool(found)
        d = Game(True, data=data, gesamt=False, driver=True)
        load(d, with_mod)
        for text, mod_too in (("with the same mod", with_mod), ("without the mod", False)):
            l = Game(True, data=data, gesamt=False)
            load(l, mod_too)
            d.ex('''
              -- every sequence of every set: { text of the event, paths the driver hears }
              function everything()
                local out = {}
                local original, add = AnnouncementSpeakers.mpOriginalPlayOnTrain, nil
                for _, contentType in ipairs({ "fb7Routes", "ibisRoutes", "hhaIbisRoutes" }) do
                  local data = AnnouncementData.get(contentType)
                  data = data and (data.variantOf or data)
                  for id in pairs(data and data.announcementSets or {}) do
                    local variant = AnnouncementData._getVariant(data, id)
                    local function one(sequence)
                      if type(sequence) == "table" and type(sequence[1]) == "string" then
                        local paths = AnnouncementData.resolve(variant, sequence, "inside", 1)
                        if #paths > 0 then
                          AnnouncementSpeakers.playOnTrain(train, "inside", paths, 0)
                          for _, v in ipairs(train.vehicles) do v.components[AnnouncementSpeakers]:stop("inside") end
                          local e = MP_Takeover.driving.vehicleEvents
                          MP_Takeover.driving.vehicleEvents = nil
                          table.insert(out, { set = id, text = e[1].text, paths = table.concat(paths, " ") })
                        end
                      end
                    end
                    for _, f in ipairs({ "zpAnn", "etAnn", "endAnn", "notOutAnn" }) do one(variant[f]) end
                    for _, route in pairs(variant.routes or {}) do
                      for _, f in ipairs({ "cabAnn", "etAnn", "doorAnn" }) do for _, s in pairs(route[f] or {}) do one(s) end end
                      for _, st in ipairs(route.stations) do one(st.A); one(st.B) end
                    end
                    for _, line in pairs(variant.lines or {}) do for _, b in ipairs(line.branches or {}) do for _, st in ipairs(b) do
                      one(st.A); one(st.B); one(st.terminusA); one(st.terminusB) end end end
                    for _, m in pairs(variant.manualAnnouncements or {}) do one(m.parts) end
                  end
                end
                return out
              end''')
            same = standard = silent = wrong = places = 0
            examples = []
            for e in d.g.everything().values():
                l.ex("for _, v in ipairs(train.vehicles) do v.components[AnnouncementSpeakers]:stop('inside') end; heard = {}")
                deliver(l, [{"car": 1, "key": "say", "num": 1, "text": e.text}])
                h = l.heard()
                places += 1
                got = h[0][2] if h else None
                if got == e.paths:
                    same += 1
                elif got is None:
                    silent += 1
                    examples.append(e.text)
                elif not mod_too and e.set != 0 and name not in got:
                    standard += 1
                else:
                    wrong += 1
                    examples.append((e.text, got))
            check(places > 100 and wrong == 0 and (same == places if mod_too or not with_mod else same > 0),
                  f"{city}, a listener {text}: {places} announcements, {same} the same, {standard} the game's own instead, {silent} silent, {wrong} wrong {examples[:4]}")


def main():
    parts = sys.argv[1:] or ["model", "game", "trains", "data"]
    for real in (False, True):
        if ("model" if not real else "game") not in parts and not (real and ("data" in parts or "trains" in parts)):
            continue
        if real and not os.path.isfile(os.path.join(CORE, "SubwaySim2_Core/Content/Lua/RailVehicle/Announcements/AnnouncementData.lua")):
            print("\nSKIPPED: the game's Lua (MP_GAME_LUA)")
            continue
        print("\n######## " + ("the game's Lua" if real else "model"))
        if not real or "game" in parts:
            speakers(real)
            mods(real)
            pis(real)
            devices(real)
            gesamt_devices(real)
            hostile(real)
        if real and "trains" in parts:
            trains()
        if real and "data" in parts:
            real_data()
    print()
    print("RESULT: " + ("ALL PASS" if not fails else f"{len(fails)} FAILED: " + "; ".join(fails)))
    return 1 if fails else 0


if __name__ == "__main__":
    sys.exit(main())
