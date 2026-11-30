package ReserveStation {
    private import ScalarValues::*;

    // What a requirement may measure of a run. The generator gives these
    // their meaning; here they only need to be declared.
    calc def timeWhen { in condition : Boolean; return : Real; }
    calc def valueAtEnd { in value : Real; return : Real; }
    calc def minimumOf { in value : Real; return : Real; }
    calc def maximumOf { in value : Real; return : Real; }

    part def ReserveBattery {
        attribute charge : Real;
        attribute loadPower : Real;
    }

    part def Load {
        attribute requestedPower : Real;
        attribute actualPower : Real;
    }

    state def PowerManager {
        in attribute charge : Real;
        out attribute requestedPower : Real;
        attribute thresholdPercent : Integer default 20;
        attribute normalWatts : Integer default 40;
        attribute lowPowerWatts : Integer default 10;

        entry; then Normal;
        state Normal { entry assign requestedPower := normalWatts; }
        state LowPower { entry assign requestedPower := lowPowerWatts; }
        transition conserve first Normal accept when charge <= thresholdPercent / 100 then LowPower;
    }

    part def Station {
        part battery : ReserveBattery;
        part load : Load;
        state manager : PowerManager;

        connection sense connect battery.charge to manager.charge;
        connection command connect manager.requestedPower to load.requestedPower;
        connection supply connect load.actualPower to battery.loadPower;
    }

    requirement def ChargeReserve {
        doc /* The station stays above its reserve for a minimum time. */
        subject station : Station;
        attribute reservePercent : Integer default 10;
        attribute minimumSeconds : Integer default 300;
        require constraint {
            timeWhen(station.battery.charge <= reservePercent / 100) >= minimumSeconds
        }
    }

    analysis def ReserveStudy {
        subject station : Station;
        attribute duration : Integer default 340;
        satisfy requirement reserve : ChargeReserve by station;

        part baseline : Station;
        part early : Station {
            state :>> manager {
                attribute :>> thresholdPercent = 25;
            }
        }
    }
}
