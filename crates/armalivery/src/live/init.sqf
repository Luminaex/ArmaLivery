// Written by ArmaLivery, which puts its own version back whenever this file differs from it.
//
// Looks every second for the next live\manifest_<number>.txt and shows what the newest one says: vehicles, and people in
// a uniform or with a backpack, side by side in a row in front of where the player began. The game keeps the files open
// that it has read, so ArmaLivery never writes one again but adds others under new names.
[] spawn {
    waitUntil {time > 0};
    player allowDamage false;
    // the time of day, to see the finishes under a moving sun: a whole day goes by in about two minutes
    {
        _x params ["_label", "_hour"];
        player addAction [format ["Time: %1", _label], {
            params ["", "", "", "_hour"];
            skipTime ((_hour - dayTime + 24) % 24);
        }, _hour, 0, false, false];
    } forEach [["dawn", 6], ["noon", 12], ["dusk", 18.5], ["night", 0]];
    player addAction ["Day and night: start or stop", {
        if (isNil "ArmaLivery_dayCycle") then {
            ArmaLivery_dayCycle = addMissionEventHandler ["EachFrame", {skipTime (0.2 * diag_deltaTime)}];
        } else {
            removeMissionEventHandler ["EachFrame", ArmaLivery_dayCycle];
            ArmaLivery_dayCycle = nil;
        };
    }, nil, 0, false, false];
    // binoculars that can see heat, for what a layer does to a thermal camera, and vehicles that are warm enough to show it
    player addMagazine "Laserbatteries";
    player addWeapon "Laserdesignator";
    {
        _x params ["_label", "_heat"];
        player addAction [format ["Vehicles: %1", _label], {
            params ["", "", "", "_heat"];
            {_x setVehicleTIPars [_heat, _heat, _heat]} forEach vehicles;
        }, _heat, 0, false];
    } forEach [["engine hot", 1], ["engine cold", 0]];
    private _start = getPosATL player;
    private _facing = getDir player;

    private _fnc_vehicle = {
        params ["_class"];
        private _vehicle = objNull;
        // in one go, before the game gives it a random livery
        isNil {
            _vehicle = createVehicle [_class, [0, 0, 0], [], 0, "NONE"];
            _vehicle setVariable ["BIS_enableRandomization", false];
        };
        _vehicle allowDamage false;
        _vehicle setDir (_facing + 120);
        _vehicle
    };

    private _fnc_person = {
        params ["_class", "_turn"];
        private _group = createGroup [civilian, true];
        private _person = _group createUnit [_class, [0, 0, 0], [], 0, "CAN_COLLIDE"];
        _person allowDamage false;
        _person disableAI "MOVE";
        removeAllWeapons _person;
        removeVest _person;
        removeBackpack _person;
        removeHeadgear _person;
        removeGoggles _person;
        _person setDir (_facing + _turn);
        _person
    };

    private _fnc_getOut = {
        if (!isNull objectParent player) then {
            moveOut player;
            waitUntil {isNull objectParent player};
        };
    };

    // brings the player before one of them
    private _fnc_goTo = {
        params ["", "", "", "_arguments"];
        _arguments params ["_object", "_reach", "_facing", "_fnc_getOut"];
        if (isNull _object) exitWith {};
        call _fnc_getOut;
        player setDir _facing;
        player setVehiclePosition [_object getPos [_reach, _facing + 180], [], 0, "CAN_COLLIDE"];
    };

    private _seen = 0;
    // of each its key, the object, how far it reaches along the row, and from how far away it is looked at
    private _shown = [];
    private _actions = [];
    while {true} do {
        private _newest = _seen;
        while {fileExists format ["live\manifest_%1.txt", _newest + 1]} do {
            _newest = _newest + 1;
        };
        if (_newest > _seen) then {
            _seen = _newest;
            private _items = parseSimpleArray loadFile format ["live\manifest_%1.txt", _seen];
            private _keys = _items apply {_x select 0};

            // the same ones are kept where they are, so that you can sit in one or walk round it meanwhile
            private _kept = [];
            {
                _x params ["_key", "_object"];
                if (_key in _keys && {alive _object}) then {
                    _kept pushBack _x;
                } else {
                    if (player in _object) then {
                        call _fnc_getOut;
                    };
                    deleteVehicle _object;
                    waitUntil {isNull _object};
                };
            } forEach _shown;
            _shown = _kept;

            {player removeAction _x} forEach _actions;
            _actions = [];
            {
                _x params ["_key", "_kind", "_class", "_name", "_textures", "_materials"];
                private _index = _shown findIf {(_x select 0) == _key};
                if (_index < 0) then {
                    private _object = switch (_kind) do {
                        case "vehicle": {[_class] call _fnc_vehicle};
                        case "person": {[_class, 180] call _fnc_person};
                        case "uniform": {
                            private _wearer = ["B_Survivor_F", 180] call _fnc_person;
                            _wearer forceAddUniform _class;
                            _wearer
                        };
                        case "backpack": {
                            private _wearer = ["B_Survivor_F", 0] call _fnc_person;
                            _wearer addBackpack _class;
                            _wearer
                        };
                    };
                    private _isVehicle = _kind == "vehicle";
                    // whichever way it is turned, it fits in a circle of this size
                    private _size = if (_isVehicle) then {(sizeOf _class) max 4} else {1};
                    private _reach = _size / 2 + ([2.5, 8] select _isVehicle);

                    // the first gap in the row, from the middle to the right, that has room for it and a way past it
                    private _width = _size + 3;
                    private _left = -_width / 2;
                    private _taken = _shown apply {_x select 2};
                    _taken sort true;
                    {
                        _x params ["_from", "_to"];
                        if (_left < _to && {_left + _width > _from}) then {
                            _left = _to;
                        };
                    } forEach _taken;
                    private _along = _start getPos [_left + _width / 2, _facing + 90];
                    private _place = _along getPos [_reach, _facing];
                    // it must not come down on the player
                    if (isNull objectParent player && {player distance2D _place < _size / 2 + 1}) then {
                        player setVehiclePosition [_along, [], 0, "CAN_COLLIDE"];
                    };
                    _object setVehiclePosition [_place, [], 0, "CAN_COLLIDE"];
                    _index = _shown pushBack [_key, _object, [_left, _left + _width], _reach];
                };
                (_shown select _index) params ["", "_object", "", "_reach"];
                private _painted = if (_kind == "backpack") then {backpackContainer _object} else {_object};
                {
                    _painted setObjectTexture _x;
                } forEach _textures;
                // only vehicles have any
                {
                    _painted setObjectMaterial _x;
                } forEach _materials;
                private _arguments = [_object, _reach, _facing, _fnc_getOut];
                _actions pushBack (player addAction [format ["Go to %1", _name], _fnc_goTo, _arguments, 0, false]);
            } forEach _items;

            systemChat format ["ArmaLivery: %1 shown, number %2. The action menu takes you to each", count _items, _seen];
        };
        sleep 1;
    };
};
