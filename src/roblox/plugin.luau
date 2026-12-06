--!nonstrict
-- RoHand companion plugin, installed by `rohand studio install`.
--
-- It lets the rohand agent harness run Luau in this Studio session: it long-polls the RoHand bridge on localhost,
-- runs each piece of code it is given, and sends back what the code printed and returned. In edit mode each run is
-- one undo step (Ctrl+Z undoes it). The toolbar button turns it off and on.

local HttpService = game:GetService("HttpService")
local RunService = game:GetService("RunService")
local ChangeHistoryService = game:GetService("ChangeHistoryService")

local PORT = {{PORT}}
local VERSION = "{{VERSION}}"
local BASE = "http://localhost:" .. PORT
local SETTING = "RoHandEnabled"
local MAX_LINES = 5000
local MAX_CHARS = 400000
local MAX_RETURN_CHARS = 100000

local function contextName(): string
	if RunService:IsEdit() then
		return "edit"
	elseif RunService:IsServer() then
		return "server"
	end
	return "client"
end

local CONTEXT = contextName()
local SESSION = HttpService:GenerateGUID(false)
local running = true

local function readEnabled(): boolean
	local value = plugin:GetSetting(SETTING)
	return value == nil or value == true
end

local enabled = readEnabled()

if CONTEXT == "edit" then
	local toolbar = plugin:CreateToolbar("RoHand")
	local button = toolbar:CreateButton(
		"RoHand",
		"Let the rohand agent run Luau in this Studio session (click to turn it off or on)",
		"",
		"RoHand"
	)
	button.ClickableWhenViewportHidden = true
	button:SetActive(enabled)
	button.Click:Connect(function()
		enabled = not enabled
		plugin:SetSetting(SETTING, enabled)
		button:SetActive(enabled)
		print(if enabled then "[RoHand] on: the agent can run code in this Studio session" else "[RoHand] off")
	end)
end

local function now(): number
	return DateTime.now().UnixTimestampMillis / 1000
end

local function describe(value: any, depth: number?): string
	local level = depth or 0
	local kind = typeof(value)
	if kind == "string" then
		return string.format("%q", value)
	elseif kind == "Instance" then
		local ok, full = pcall(function()
			return value:GetFullName()
		end)
		return (if ok then full else tostring(value)) .. " (" .. value.ClassName .. ")"
	elseif kind == "table" then
		if level >= 3 then
			return "{...}"
		end
		local parts = {}
		local length = #value
		local count = 0
		for _ in value do
			count += 1
		end
		if length > 0 and count == length then
			for i = 1, math.min(length, 50) do
				table.insert(parts, describe(value[i], level + 1))
			end
			if length > 50 then
				table.insert(parts, string.format("... %d more", length - 50))
			end
		else
			local shown = 0
			for k, v in value do
				shown += 1
				if shown > 50 then
					table.insert(parts, string.format("... %d more", count - 50))
					break
				end
				local key = if type(k) == "string" and string.match(k, "^[%a_][%w_]*$")
					then k
					else "[" .. describe(k, level + 1) .. "]"
				table.insert(parts, key .. " = " .. describe(v, level + 1))
			end
		end
		return "{" .. table.concat(parts, ", ") .. "}"
	end
	return tostring(value)
end

local function beginRecording(name: string): string?
	local ok, id = pcall(function()
		return ChangeHistoryService:TryBeginRecording(name)
	end)
	if ok and id then
		return id
	end
	pcall(function()
		ChangeHistoryService:SetWaypoint("Before " .. name)
	end)
	return nil
end

local function finishRecording(id: string?, name: string)
	if id then
		pcall(function()
			ChangeHistoryService:FinishRecording(id, Enum.FinishRecordingOperation.Commit)
		end)
	else
		pcall(function()
			ChangeHistoryService:SetWaypoint(name)
		end)
	end
end

local function runJob(job)
	local output = {}
	local chars = 0
	local truncated = false
	local function emit(prefix: string, ...)
		local n = select("#", ...)
		local parts = table.create(n)
		for i = 1, n do
			parts[i] = tostring((select(i, ...)))
		end
		local line = prefix .. table.concat(parts, " ")
		if #output < MAX_LINES and chars + #line <= MAX_CHARS then
			table.insert(output, line)
			chars += #line
		else
			truncated = true
		end
	end

	local timeout = tonumber(job.timeout) or 30
	local result = { id = job.id, context = CONTEXT, place = game.Name, output = output, returns = {} }
	local fn, compileError = loadstring(job.code, "=rohand")
	if not fn then
		result.ok = false
		result.error = tostring(compileError)
		return result
	end

	local env = setmetatable({
		print = function(...)
			emit("", ...)
			print("[RoHand]", ...)
		end,
		warn = function(...)
			emit("[warn] ", ...)
			warn("[RoHand]", ...)
		end,
	}, { __index = getfenv(1) })
	setfenv(fn, env)

	local name = "RoHand: run code"
	local recording = if CONTEXT == "edit" then beginRecording(name) else nil
	local started = now()
	local finished = false
	local packed
	local thread = task.spawn(function()
		packed = table.pack(xpcall(fn, function(err)
			return debug.traceback(tostring(err), 2)
		end))
		finished = true
	end)
	while not finished and now() - started < timeout do
		task.wait()
	end
	if not finished then
		pcall(task.cancel, thread)
	end
	if CONTEXT == "edit" then
		finishRecording(recording, name)
	end

	result.duration = now() - started
	if not finished then
		result.ok = false
		result.error = string.format("timed out after %ds; the code was stopped", timeout)
	elseif packed[1] then
		result.ok = true
		for i = 2, packed.n do
			local text = describe(packed[i])
			if #text > MAX_RETURN_CHARS then
				text = string.sub(text, 1, MAX_RETURN_CHARS) .. string.format("... [%d more characters]", #text - MAX_RETURN_CHARS)
			end
			table.insert(result.returns, text)
		end
	else
		result.ok = false
		result.error = tostring(packed[2])
	end
	if truncated then
		table.insert(output, "[output truncated]")
	end
	return result
end

local warned = {}
local function warnOnce(key: string, message: string)
	if not warned[key] then
		warned[key] = true
		warn("[RoHand] " .. message)
	end
end

local function request(method: string, path: string, body: any?)
	return pcall(function()
		return HttpService:RequestAsync({
			Url = BASE .. path,
			Method = method,
			Headers = { ["Content-Type"] = "application/json", ["X-RoHand-Plugin"] = VERSION },
			Body = if body ~= nil then HttpService:JSONEncode(body) else nil,
		})
	end)
end

local function pollQuery(): string
	local fields = {
		session = SESSION,
		context = CONTEXT,
		place = game.Name,
		placeId = tostring(game.PlaceId),
		studio = version(),
		plugin = VERSION,
	}
	local parts = {}
	for key, value in fields do
		table.insert(parts, key .. "=" .. HttpService:UrlEncode(value))
	end
	return table.concat(parts, "&")
end

local function sendResult(result)
	for _ = 1, 3 do
		local ok, response = request("POST", "/plugin/result", result)
		if ok and response.Success then
			return
		end
		if not ok and string.find(tostring(response), "JSON") then
			-- The output could not be encoded: send what can be.
			result = { id = result.id, ok = false, output = {}, returns = {}, error = "the result could not be encoded as JSON" }
		end
		task.wait(0.5)
	end
end

task.spawn(function()
	local failures = 0
	while running do
		if CONTEXT ~= "edit" then
			enabled = readEnabled()
		end
		if not enabled then
			task.wait(1)
			continue
		end
		local ok, response = request("GET", "/plugin/poll?" .. pollQuery())
		if not ok then
			local message = string.lower(tostring(response))
			if string.find(message, "not enabled") or string.find(message, "permission") then
				warnOnce(
					"http",
					"Studio blocked HTTP requests to localhost. Allow them for RoHand under Plugins > Manage Plugins."
				)
			end
			failures += 1
			task.wait(math.min(0.5 + failures * 0.5, 3))
		elseif response.StatusCode == 200 then
			failures = 0
			local decoded, job = pcall(function()
				return HttpService:JSONDecode(response.Body)
			end)
			if decoded and type(job) == "table" and job.id then
				sendResult(runJob(job))
			end
		elseif response.StatusCode == 204 then
			failures = 0
		else
			failures += 1
			task.wait(1)
		end
	end
end)

plugin.Unloading:Connect(function()
	running = false
end)
